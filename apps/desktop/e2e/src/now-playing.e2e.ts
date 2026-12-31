import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { copyFile, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { promisify } from 'node:util';
import { launchAgain, repoRoot, startApp, targetDir, type RunningApp } from './app.ts';
import { COMPILE_TIMEOUT_MS } from './load-module.ts';
import { taggedSilentWav } from './silent-wav.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const TOOL = path.join(
	targetDir,
	'debug',
	`streamline-plugin${process.platform === 'win32' ? '.exe' : ''}`
);
const EXAMPLE = path.join(repoRoot, 'sdk/examples/now-playing');
const PLUGIN = 'com.example.now-playing';
const WINDOW = `section:has(iframe[title="${PLUGIN}"])`;
const NOTHING = 'Er speelt niets';
const LONG_TITLE =
	'A title that goes on and on, far past the edge of the window (Extended Club Mix, 2027)';
const ENVIRONMENT = {
	STREAMLINE_AUDIO_BACKEND: 'null',
	LANGUAGE: 'nl',
	LC_ALL: 'nl_NL.UTF-8'
};

interface Place {
	x: number;
	y: number;
	width: number;
	height: number;
}

const moduleWindow = (id: string, moduleId: string, place: Place, zIndex: number) => ({
	id,
	moduleId,
	title: '',
	...place,
	zIndex,
	minimized: false,
	settingsJson: '{}'
});
const deck = (id: string, y: number) =>
	moduleWindow(id, 'streamline.deck', { x: 16, y, width: 420, height: 300 }, 1);
const example = (width: number, height: number) =>
	moduleWindow('heard', PLUGIN, { x: 450, y: 16, width, height }, 2);

/** In Dutch, so a text of the example that is in English fails. */
describe('the example that shows what can be heard now', () => {
	let folder: string;
	let dataDir: string;
	let app: RunningApp;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);
	const inExample = async <T>(action: () => Promise<T>) => {
		await app.ui.switchToFrame(`${WINDOW} iframe`);
		try {
			return await action();
		} finally {
			await app.ui.switchToFrame(null);
		}
	};
	const appears = (selector: string, timeoutMs?: number) =>
		waitUntil(
			selector,
			() => run<boolean>('return !!document.querySelector(arguments[0]);', selector),
			timeoutMs
		);

	/** Waits for the two lines of the window. */
	const shows = async (title: string, artist = '') => {
		await appears(`${WINDOW} iframe`, COMPILE_TIMEOUT_MS);
		await inExample(() =>
			waitUntil(`"${title}" and "${artist}"`, async () => {
				const lines = await run<string[]>(
					`return [...document.querySelectorAll('main p')].map((line) => line.textContent.trim());`
				);
				return lines[0] === title && lines[1] === artist;
			})
		);
	};
	const places = () =>
		inExample(() =>
			run<Place[]>(
				`return [...document.querySelectorAll('main, main p')].map((element) => {
					const { x, y, width, height } = element.getBoundingClientRect();
					return { x, y, width, height };
				});`
			)
		);
	/** Whether the long title is cut off, and everything else is in view. */
	const fitsInItsWindow = () =>
		inExample(() =>
			run<boolean>(
				`const lines = [...document.querySelectorAll('main p')];
				const areInView = lines.every((line) => {
					const { left, top, right, bottom } = line.getBoundingClientRect();
					return left >= 0 && top >= 0 && right <= innerWidth && bottom <= innerHeight;
				});
				const { scrollWidth, scrollHeight } = document.documentElement;
				return areInView && lines[0].scrollWidth > lines[0].clientWidth &&
					scrollWidth <= innerWidth && scrollHeight <= innerHeight;`
			)
		);

	const dialogSays = (text: string, timeoutMs?: number) =>
		waitUntil(
			`the dialog with "${text}"`,
			() =>
				run<boolean>(
					`return !!document.querySelector('[role="dialog"]')?.innerText.includes(arguments[0]);`,
					text
				),
			timeoutMs
		);
	const press = (label: string) =>
		waitUntil(`the button ${label}`, () =>
			run<boolean>(
				`const button = [...document.querySelectorAll('[role="dialog"] button')].find(
					(candidate) => candidate.innerText.trim() === arguments[0]
				);
				button?.click();
				return !!button;`,
				label
			)
		);
	/** What a double-click on the file does while the app runs. */
	const openFile = async () => {
		const launch = await launchAgain(dataDir, ['now-playing.slplugin'], folder);
		assert.equal(launch.exitCode, 0, launch.output);
	};

	const showLayout = async (...instances: ReturnType<typeof moduleWindow>[]) => {
		await app.inspect.call('rpc', {
			command: 'layout_save',
			args: {
				layout: {
					id: 'e2e',
					name: 'E2E',
					isActive: true,
					createdAt: 0,
					updatedAt: 0,
					instances
				}
			}
		});
	};
	const deckCommand = (command: string, deckId: string, args: Record<string, unknown> = {}) =>
		app.inspect.call('rpc', { command, args: { deckId, ...args } });
	const loadFile = (deckId: string, name: string) =>
		deckCommand('deck_load_file', deckId, { path: path.join(folder, name), playNow: true });
	/** The way of the user, which also lets `loadFile` load the same file later. */
	const dropOnDeck = async (deckId: string, name: string) => {
		const at = await run<{ x: number; y: number }>(
			`const { x, y, width, height } = document
				.querySelector('[data-window-id="' + arguments[0] + '"] [data-testid="deck-duration"]')
				.getBoundingClientRect();
			return { x: x + width / 2, y: y + height / 2 };`,
			deckId
		);
		await app.inspect.call('drop_files', {
			paths: [path.join(folder, name)],
			at: { ...at, shift: false }
		});
		await waitUntil(`the song in ${deckId}`, async () => {
			const entries =
				await app.inspect.call<{ instance: string; state: Record<string, unknown> }[]>(
					'store_dump'
				);
			return entries.some((entry) => entry.instance === deckId && entry.state.currentSong);
		});
	};

	before(
		async () => {
			folder = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-now-playing-'));
			dataDir = path.join(folder, 'data');
			// The way of an author, so the example keeps working with the tool.
			await promisify(execFile)(TOOL, ['pack'], {
				cwd: EXAMPLE,
				// The packages are there already.
				env: { ...process.env, pnpm_config_verify_deps_before_run: 'false' }
			});
			await copyFile(
				path.join(EXAMPLE, `dist/${PLUGIN}-1.0.0.slplugin`),
				path.join(folder, 'now-playing.slplugin')
			);
			await writeFile(path.join(folder, 'first.wav'), taggedSilentWav(60, 'First', 'Alice'));
			await writeFile(path.join(folder, 'long.wav'), taggedSilentWav(60, LONG_TITLE, 'Bob'));
			app = await startApp({ environment: ENVIRONMENT, dataDir });
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).length > 0,
				SHELL_TIMEOUT_MS
			);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		if (folder) await rm(folder, { recursive: true, force: true, maxRetries: 5 });
	});

	it('is installed from its file, and runs at once', async () => {
		await openFile();
		await dialogSays('Een plugin installeren doe je op eigen risico.');
		// The button does nothing until the user can have seen the question.
		await sleep(700);
		await press('Installeren');
		await dialogSays('De plugin werkt in een eigen venster.', COMPILE_TIMEOUT_MS);
		await press('Venster openen');

		await shows(NOTHING);
	});

	it('is installed already when its file is opened again', async () => {
		await openFile();

		await dialogSays('Deze plugin is al geïnstalleerd.');
		await press('Sluiten');
		await waitUntil('no dialog', () =>
			run<boolean>(`return !document.querySelector('[role="dialog"]');`)
		);
	});

	describe('with decks', () => {
		let linePlaces: Place[];

		before(
			async () => {
				await showLayout(deck('deck-1', 16), deck('deck-2', 330), example(360, 160));
				await app.ui.reload();
				await appears('[data-window-id="deck-2"] [data-testid="deck-duration"]');
				await shows(NOTHING);
				linePlaces = await places();
			},
			{ timeout: 60_000 }
		);

		it('shows the title and the artist of the song that plays', async () => {
			await dropOnDeck('deck-1', 'first.wav');
			await shows(NOTHING);

			await deckCommand('deck_play', 'deck-1');

			await shows('First', 'Alice');
			assert.deepEqual(await places(), linePlaces);
		});

		it('shows the song that started last, and moves nothing for a long title', async () => {
			await dropOnDeck('deck-2', 'long.wav');
			await deckCommand('deck_play', 'deck-2');

			await shows(LONG_TITLE, 'Bob');
			assert.deepEqual(await places(), linePlaces);
			assert.equal(await fitsInItsWindow(), true);
		});

		it('goes back to the other song when that stops, and says when nothing plays', async () => {
			await deckCommand('deck_pause', 'deck-2');
			await shows('First', 'Alice');

			await deckCommand('deck_pause', 'deck-1');
			await shows(NOTHING);
			assert.deepEqual(await places(), linePlaces);
		});

		// Without a reload, so the page of the example stays the same one.
		it('follows a deck that goes and one that comes', async () => {
			await deckCommand('deck_play', 'deck-1');
			// Two starts in the same millisecond have no last one.
			await shows('First', 'Alice');
			await deckCommand('deck_play', 'deck-2');
			await shows(LONG_TITLE, 'Bob');

			await showLayout(deck('deck-1', 16), example(360, 160));
			await shows('First', 'Alice');

			await showLayout(deck('deck-1', 16), deck('deck-3', 330), example(360, 160));
			await loadFile('deck-3', 'long.wav');
			await shows(LONG_TITLE, 'Bob');
		});

		it('keeps both lines in view in the smallest window', async () => {
			await showLayout(deck('deck-3', 330), example(200, 150));
			await app.ui.reload();

			await shows(LONG_TITLE, 'Bob');
			assert.equal(await fitsInItsWindow(), true);
		});
	});
});
