import assert from 'node:assert/strict';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { silentWav } from './silent-wav.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
const LIBRARY = '[data-window-id="library-1"]';
const ROWS = `${LIBRARY} [data-song-row]`;
const TITLES = ['Alpha', 'Bravo', 'Charlie', 'Delta', 'Echo', 'Foxtrot'];

describe('dragging songs in the Library with Ctrl or Shift held at the press, in the real app', () => {
	let dataDir: string;
	let app: RunningApp;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);

	const row = (title: string) =>
		run<{ x: number; y: number; height: number }>(
			`const row = [...document.querySelectorAll(arguments[0])]
				.find((element) => element.textContent.trim().startsWith(arguments[1]));
			const { x, y, width, height } = row.getBoundingClientRect();
			return { x: x + width / 2, y: y + height / 2, height };`,
			ROWS,
			title
		);
	/** The titles in the order of the list, as the host has them. */
	const order = async () => {
		const { items } = await app.inspect.call<{ items: { title: string }[] }>('rpc', {
			command: 'library_page',
			args: { folderId: 'all-media', text: '', offset: 0 }
		});
		return items.map(({ title }) => title);
	};
	const waitForSelected = (...titles: string[]) =>
		waitUntil(`${titles.join(', ')} to be selected`, async () => {
			const selected = await run<string[]>(
				`return [...document.querySelectorAll(arguments[0] + '[aria-pressed="true"]')]
					.map((element) => element.textContent.trim());`,
				ROWS
			);
			return (
				selected.length === titles.length && selected.every((text, i) => text.startsWith(titles[i]))
			);
		});
	/** Waits for the list to have this order, on the screen too, so the next test finds its rows. */
	const waitForOrder = (titles: string[]) =>
		waitUntil(`${titles.join(', ')} in this order`, async () => {
			const shown = await run<string[]>(
				`return [...document.querySelectorAll(arguments[0])]
					.map((element) => element.textContent.trim());`,
				ROWS
			);
			return (
				String(await order()) === String(titles) &&
				shown.every((text, i) => text.startsWith(titles[i]))
			);
		});
	/** The list shows that songs are dragged, so the press turned into a drag and is no click. */
	const isDragging = () =>
		run<boolean>(
			`return document.querySelector(arguments[0]).classList.contains('cursor-grabbing');`,
			`${LIBRARY} [data-library-list]`
		);
	/** A little lower on the row of `title`: far enough for a drag, on the same row. */
	const lowerOnRow = async (title: string) => {
		const { x, y, height } = await row(title);
		return { x, y: y + height / 4 };
	};

	before(
		async () => {
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			const music = path.join(dataDir, 'music');
			await mkdir(music);
			const paths = TITLES.map((title) => path.join(music, `${title}.wav`));
			for (const file of paths) await writeFile(file, silentWav(5));
			app = await startApp({
				dataDir,
				environment: { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: 'en' }
			});
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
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
						instances: [
							{
								id: 'library-1',
								moduleId: 'streamline.library',
								title: '',
								x: 16,
								y: 16,
								width: 380,
								height: 520,
								zIndex: 1,
								minimized: false,
								settingsJson: '{}'
							}
						]
					}
				}
			});
			await app.ui.reload();
			await ignoreFocusLossOfTheSystem(app);
			await app.inspect.call('drop_files', { paths });
			await app.inspect.call('rpc', {
				command: 'library_add',
				args: {
					request: {
						paths,
						folderId: 'all-media',
						beforeEntryId: null,
						keepSubfolders: false,
						asFolders: false,
						choices: []
					}
				}
			});
			await waitForOrder(TITLES);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	it('adds the song to the selection with Ctrl, and drags all selected songs', async () => {
		await app.ui.clickAt(await row('Alpha'));
		await waitForSelected('Alpha');
		const echo = await row('Echo');

		await app.ui.drag(
			await row('Charlie'),
			{ x: echo.x, y: echo.y + echo.height / 4 },
			{ modifiers: ['ctrl'] }
		);

		await waitForOrder(['Bravo', 'Delta', 'Echo', 'Alpha', 'Charlie', 'Foxtrot']);
		await waitForSelected('Alpha', 'Charlie');
	});

	it('moves no song when let go on the row of the press, and only adds that song', async () => {
		await app.ui.clickAt(await row('Bravo'));
		await waitForSelected('Bravo');

		await app.ui.drag(await row('Echo'), await lowerOnRow('Echo'), {
			modifiers: ['ctrl'],
			async beforeLettingGo() {
				await waitUntil('the drag', isDragging);
				assert.equal(await run(`return document.querySelector('[data-drop-line]');`), null);
			}
		});

		await waitForSelected('Bravo', 'Echo');
		assert.deepEqual(await order(), ['Bravo', 'Delta', 'Echo', 'Alpha', 'Charlie', 'Foxtrot']);
	});

	it('takes a selected song out when a Ctrl press on it ends on its row', async () => {
		await app.ui.drag(await row('Echo'), await lowerOnRow('Echo'), {
			modifiers: ['ctrl'],
			beforeLettingGo: () => waitUntil('the drag', isDragging)
		});

		await waitForSelected('Bravo');
		assert.deepEqual(await order(), ['Bravo', 'Delta', 'Echo', 'Alpha', 'Charlie', 'Foxtrot']);
	});

	it('selects the range with Shift, and drags all of it', async () => {
		await app.ui.clickAt(await row('Delta'));
		await waitForSelected('Delta');
		const last = await row('Foxtrot');

		await app.ui.drag(
			await row('Alpha'),
			{ x: last.x, y: last.y + last.height },
			{ modifiers: ['shift'] }
		);

		await waitForOrder(['Bravo', 'Charlie', 'Foxtrot', 'Delta', 'Echo', 'Alpha']);
		await waitForSelected('Delta', 'Echo', 'Alpha');
	});

	it('keeps the added song after Escape, also when the pointer is let go on its row', async () => {
		await app.ui.clickAt(await row('Bravo'));
		await waitForSelected('Bravo');

		await app.ui.drag(await row('Charlie'), await lowerOnRow('Charlie'), {
			modifiers: ['ctrl'],
			beforeLettingGo: async () => {
				await waitUntil('the drag', isDragging);
				await app.ui.press(KEYS.escape);
				await waitUntil('the drag to end', async () => !(await isDragging()));
			}
		});

		await waitForSelected('Bravo', 'Charlie');
		assert.deepEqual(await order(), ['Bravo', 'Charlie', 'Foxtrot', 'Delta', 'Echo', 'Alpha']);
	});

	it('drags only the pressed song without Ctrl or Shift', async () => {
		const last = await row('Alpha');

		await app.ui.drag(await row('Echo'), { x: last.x, y: last.y + last.height });

		await waitForOrder(['Bravo', 'Charlie', 'Foxtrot', 'Delta', 'Alpha', 'Echo']);
		await waitForSelected('Echo');
	});
});
