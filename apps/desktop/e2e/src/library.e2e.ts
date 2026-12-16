import assert from 'node:assert/strict';
import { access, mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { silentWav } from './silent-wav.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const SONG_SECONDS = 30;

const moduleWindow = (moduleId: string, x: number, zIndex: number) => ({
	id: `${moduleId}-a`,
	moduleId,
	title: moduleId,
	x,
	y: 20,
	width: 380,
	height: 320,
	zIndex,
	minimized: false,
	settingsJson: '{}'
});

describe('the library in the app', () => {
	let app: RunningApp;
	let music: string;

	const storeState = async (instance: string, storeInterface: string) => {
		const entries = await app.inspect.call<unknown>('store_dump');
		const entry = Array.isArray(entries)
			? entries.find(
					(candidate) =>
						isRecord(candidate) &&
						candidate.instance === instance &&
						candidate.interface === storeInterface
				)
			: undefined;
		return isRecord(entry) && isRecord(entry.state) ? entry.state : {};
	};

	const deckState = () => storeState('deck', 'streamline:deck@1');

	const deckTitle = async () => {
		const { currentSong } = await deckState();
		return isRecord(currentSong) ? currentSong.title : null;
	};

	/** The text of every element that matches, such as of every row in the list of songs. */
	const texts = (selector: string) =>
		app.ui.executeScript<string[]>(
			'return [...document.querySelectorAll(arguments[0])].map((element) => element.textContent.trim())',
			selector
		);

	const SONGS = 'ul[aria-label="Songs"] li';

	const waitForSongs = (...titles: string[]) =>
		waitUntil(`the songs ${titles.join(', ')}`, async () => {
			const rows = await texts(SONGS);
			return (
				rows.length === titles.length && rows.every((row, index) => row.startsWith(titles[index]))
			);
		});

	const doubleClickSong = async (title: string) => {
		const middle = await app.ui.executeScript<{ x: number; y: number }>(
			`const row = [...document.querySelectorAll(arguments[0])]
				.find((element) => element.textContent.trim().startsWith(arguments[1]));
			const { x, y, width, height } = row.getBoundingClientRect();
			return { x: x + width / 2, y: y + height / 2 };`,
			SONGS,
			title
		);
		await app.ui.doubleClick(middle);
	};

	const addSong = (title: string) =>
		writeFile(path.join(music, `${title}.wav`), silentWav(SONG_SECONDS));

	before(
		async () => {
			app = await startApp({ environment: { STREAMLINE_AUDIO_BACKEND: 'null' } });
			music = path.join(app.dataDir, 'music');
			await mkdir(music);
			await addSong('Help');
			await addSong('Yesterday');
			await waitUntil(
				'the heading',
				async () => (await app.ui.text('h1')) === 'Streamline',
				SHELL_TIMEOUT_MS
			);
			await app.inspect.call('rpc', {
				command: 'layout_save',
				args: {
					layout: {
						id: 'main',
						name: 'Main',
						isActive: true,
						createdAt: 0,
						updatedAt: 0,
						instances: [moduleWindow('deck', 20, 1), moduleWindow('library', 420, 2)]
					}
				}
			});
			await app.ui.executeScript('location.reload(); return null;');
			await waitUntil(
				'the empty library',
				async () => (await texts('[aria-label="library"]'))[0]?.includes('No songs yet'),
				SHELL_TIMEOUT_MS
			);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
	});

	it('refuses a folder that is not there', async () => {
		await assert.rejects(
			app.inspect.call('rpc', {
				command: 'library_add_folder',
				args: { path: path.join(music, 'nowhere') }
			}),
			/notAFolder/
		);
	});

	it('scans a folder that is added, and lists its songs', async () => {
		// The button opens a native folder dialog, which WebDriver can't reach.
		await app.inspect.call('rpc', { command: 'library_add_folder', args: { path: music } });

		await waitForSongs('Help', 'Yesterday');
		const scan = await storeState(music, 'streamline:library-scan@1');
		assert.deepEqual(scan, { scanning: false, total: 2, scanned: 2 });
		assert.deepEqual(await texts('ul[aria-label="Folders"] li'), [`music ${music}`]);
	});

	it('finds songs while the user types', async () => {
		await app.ui.type('input[type="search"]', 'yester');

		await waitForSongs('Yesterday');
	});

	it('loads a double-clicked song into the deck, which waits at its start', async () => {
		await doubleClickSong('Yesterday');

		await waitUntil('the song in the deck', async () => (await deckState()).isReady === true);
		assert.equal(await deckTitle(), 'Yesterday');
		assert.equal((await deckState()).isPlaying, false);
	});

	it('says in the library that a playing deck does not load another song', async () => {
		await app.ui.click('button[title="Play"]:enabled');
		await waitUntil('the deck to play', async () => (await deckState()).isPlaying === true);

		await doubleClickSong('Yesterday');

		await waitUntil('the refusal', async () =>
			(await texts('[aria-label="library"] [role="alert"]'))[0]?.includes('The deck is playing')
		);
		assert.equal((await deckState()).isPlaying, true);
	});

	it('finds a new song once the folder is scanned again', async () => {
		await addSong('Yesterday Once More');

		await app.ui.click('button[title="Scan again"]');

		await waitForSongs('Yesterday', 'Yesterday Once More');
	});

	it('takes a removed folder and its songs out of the library, and leaves the files', async () => {
		await app.ui.click('button[title="Remove"]');
		await app.ui.click('[role="dialog"] button.bg-danger-700');

		await waitUntil('the folder to go', async () =>
			(await texts('[aria-label="library"]'))[0]?.includes('No songs match')
		);
		assert.deepEqual(await texts('ul[aria-label="Folders"] li'), []);
		await access(path.join(music, 'Help.wav'));
		assert.equal(await deckTitle(), 'Yesterday');
	});
});
