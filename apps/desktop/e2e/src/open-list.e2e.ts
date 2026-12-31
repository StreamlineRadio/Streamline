import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, afterEach, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { COMPILE_TIMEOUT_MS } from './load-module.ts';
import { moduleScript, packModule } from './module-package.ts';
import { silentWav } from './silent-wav.ts';
import { startDisplay, type Display } from './system-keys.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const QUEUE = 'com.example.queue';
/** For what must not happen. Longer than the app waits for the page after the user let go. */
const NOTHING_MS = 1200;

describe('songs of a hostile module while the user does something else, in the real app', () => {
	let dataDir: string;
	let display: Display;
	let app: RunningApp;
	/** Where they are on the display. */
	let row: [x: number, y: number];
	let list: [x: number, y: number];
	let deck: [x: number, y: number];
	let background: [x: number, y: number];

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);
	const tellModule = (message: object) =>
		run(
			`document.querySelector('[data-window-id="queue-1"] iframe')
				.contentWindow.postMessage(arguments[0], '*');
			return null;`,
			message
		);
	const deckTitle = async () => {
		const entries = await app.inspect.call<unknown[]>('store_dump');
		const entry = entries.find(
			(candidate) => isRecord(candidate) && candidate.interface === 'streamline:deck@1'
		);
		const song = isRecord(entry) && isRecord(entry.state) ? entry.state.currentSong : null;
		return isRecord(song) ? song.title : null;
	};
	/** For the app, the user presses in the page for as long as this is so. */
	const looksPressed = () =>
		run<boolean>(
			`return document.querySelector('[data-window-id="queue-1"] iframe').matches(':active');`
		);
	const isMarked = () =>
		run<boolean>(`return document.querySelector('[data-takes-songs]') !== null;`);

	before(
		async () => {
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			display = await startDisplay();
			const song = path.join(dataDir, 'one.wav');
			await writeFile(song, silentWav(60));
			const packageFile = path.join(dataDir, 'queue.slplugin');
			await writeFile(
				packageFile,
				packModule(
					QUEUE,
					{ 'index.js': moduleScript('queue') },
					{ controls: ['streamline:library@1'] }
				)
			);
			app = await startApp({
				dataDir,
				environment: {
					...display.environment,
					STREAMLINE_AUDIO_BACKEND: 'null',
					LANGUAGE: 'en'
				}
			});
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			await app.inspect.call('load_module', { path: packageFile });
			const inWindow = { title: '', y: 16, height: 300, minimized: false, settingsJson: '{}' };
			await app.inspect.call('rpc', {
				command: 'layout_save',
				args: {
					layout: {
						id: 'e2e',
						name: 'E2E',
						isActive: true,
						createdAt: 0,
						updatedAt: 0,
						instances: [
							{ ...inWindow, id: 'queue-1', moduleId: QUEUE, x: 16, width: 300, zIndex: 1 },
							{
								...inWindow,
								id: 'deck-1',
								moduleId: 'streamline.deck',
								x: 330,
								width: 420,
								zIndex: 2
							}
						]
					}
				}
			});
			await app.ui.reload();
			await run(
				`window.addEventListener('message', ({ data }) => (window.shown = data.shown ?? window.shown));
				return null;`
			);
			await waitUntil(
				'the module',
				() => run<boolean>('return !!window.shown;'),
				COMPILE_TIMEOUT_MS
			);

			await app.inspect.call('drop_files', { paths: [song] });
			await app.inspect.call('rpc', {
				command: 'library_add',
				args: {
					request: {
						paths: [song],
						folderId: 'all-media',
						beforeEntryId: null,
						keepSubfolders: false,
						asFolders: false,
						choices: []
					}
				}
			});
			const songId = await waitUntil('the song', async () => {
				const { items } = await app.inspect.call<{ items: { songId: string }[] }>('rpc', {
					command: 'library_page',
					args: { folderId: 'all-media', text: '', offset: 0 }
				});
				return items[0]?.songId;
			});
			await tellModule({ add: songId });
			await waitUntil('its row', () => run<boolean>('return window.shown.songIds.length === 1;'));

			const corners = await run<Record<string, { x: number; y: number }>>(
				`const cornerOf = (selector) => {
					const { x, y } = document.querySelector(selector).getBoundingClientRect();
					return { x: x + screenX, y: y + screenY };
				};
				return {
					page: cornerOf('[data-window-id="queue-1"] iframe'),
					deck: cornerOf('[data-window-id="deck-1"] [data-deck-window]')
				};`
			);
			row = [corners.page.x + 40, corners.page.y + 14];
			list = [corners.page.x + 240, corners.page.y + 14];
			deck = [corners.deck.x + 200, corners.deck.y + 200];
			background = [corners.page.x + 40, corners.page.y + 330];
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		display?.stop();
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	afterEach(async () => {
		await display.useMouse('mousemove', ...background, 'mouseup', 1, 'mouseup', 2);
		// The first click only closes a list that is still open.
		await waitUntil('the page without a press', async () => {
			await display.useMouse('click', 1);
			return !(await looksPressed());
		});
		if ((await deckTitle()) === null) return;
		await run(`document.querySelector('button[title="Eject"]').click(); return null;`);
		await waitUntil('an empty deck', async () => (await deckTitle()) === null);
	});

	/**
	 * Once the list has the mouse, the page keeps looking pressed after the user lets go. When the
	 * user lets go before that, it doesn't, and then this tries again.
	 */
	async function openList() {
		await waitUntil('a list that has the mouse', async () => {
			await display.useMouse('mousemove', ...list, 'mousedown', 1, 'sleep', 0.2, 'mouseup', 1);
			await sleep(300);
			if (await looksPressed()) return true;
			await display.useMouse('mousemove', ...background, 'click', 1);
			return false;
		});
	}
	async function press(button: number, at: [x: number, y: number]) {
		await display.useMouse('mousemove', ...at, 'mousedown', button);
		await waitUntil('the press in the page', looksPressed);
	}
	/** The page says that the user drags its song and lets go of it on the deck, and the app believes it. */
	async function pretendToDrag() {
		await tellModule({ pretendTo: { x: deck[0] - row[0] + 40, y: deck[1] - row[1] + 14 } });
		await waitUntil('the app to believe that the user presses in the page', isMarked);
	}
	async function assertNothingLoads() {
		await display.useMouse('mousemove', deck[0] + 5, deck[1] + 5);
		await sleep(NOTHING_MS);
		assert.equal(await deckTitle(), null);
		assert.equal(await isMarked(), false);
	}

	it('go nowhere when a press on a deck closes the list, whatever the page says', async () => {
		await openList();
		await pretendToDrag();

		await display.useMouse('mousemove', ...deck, 'sleep', 0.1, 'click', 1);

		await assertNothingLoads();
	});

	it('go nowhere when the user drags with the middle button', async () => {
		await press(2, row);
		await pretendToDrag();

		await display.useMouse('mousemove', ...deck, 'sleep', 0.1, 'mouseup', 2);

		await assertNothingLoads();
	});

	it('go to the deck when the user drags them there', async () => {
		await press(1, row);
		await display.useMouse('mousemove', row[0] + 60, row[1] + 60, 'mousemove', ...deck);
		await waitUntil('the mark on the deck', isMarked);
		await display.useMouse('mouseup', 1);

		await waitUntil('the song in the deck', async () => (await deckTitle()) === 'one');
	});

	describe('the first press after the list has closed', () => {
		const titleBar = async (): Promise<[x: number, y: number]> => {
			const { x, y } = await run<{ x: number; y: number }>(
				`const { x, y } = document
					.querySelector('[data-window-id="queue-1"] [data-drag-handle]').getBoundingClientRect();
				return { x: x + screenX, y: y + screenY };`
			);
			return [x + 60, y + 8];
		};
		const drag = ([x, y]: [x: number, y: number], to: [x: number, y: number]) =>
			display.useMouse(
				...['mousemove', x, y, 'mousedown', 1, 'sleep', 0.1],
				...['mousemove', x + 10, y + 10, 'sleep', 0.1, 'mousemove', ...to, 'sleep', 0.3],
				...['mouseup', 1]
			);

		it('drags a song of the module, after a choice', async () => {
			await openList();
			await display.useMouse('mousemove', list[0], list[1] + 40, 'sleep', 0.1, 'click', 1);

			await drag(row, deck);

			await waitUntil('the song in the deck', async () => (await deckTitle()) === 'one');
		});

		it('drags the window of the module, after Escape', async () => {
			await openList();
			await display.useMouse('key', 'Escape');
			const [x, y] = await titleBar();

			await drag([x, y], [x + 40, y + 30]);

			await waitUntil('the window at its new place', async () => (await titleBar())[0] > x);
		});

		it('clicks on no button that the user held before, when the keyboard opened the list', async () => {
			const held = await run<{ x: number; y: number }>(
				`const button = document.createElement('button');
				const box = document.createElement('select');
				button.textContent = 'Stop';
				box.append(new Option('one'), new Option('two'));
				const place = document.createElement('div');
				place.style.cssText = 'position: fixed; left: 800px; top: 100px; z-index: 9999';
				place.append(button, box);
				document.body.append(place);
				window.box = box;
				window.heard = [];
				for (const type of ['pointerdown', 'pointerup', 'mouseup', 'click']) {
					button.addEventListener(type, () => window.heard.push(type));
				}
				const { x, y } = button.getBoundingClientRect();
				return { x: x + screenX + 8, y: y + screenY + 8 };`
			);
			// A right click opens a menu, and that has the mouse when the user lets go of both buttons.
			await display.useMouse(
				...['mousemove', held.x, held.y, 'mousedown', 1, 'sleep', 0.1],
				...['mousedown', 3, 'sleep', 0.2, 'mouseup', 3, 'mouseup', 1, 'sleep', 0.2],
				...['key', 'Escape', 'sleep', 0.3]
			);
			await run('window.box.focus(); return null;');
			await display.useMouse(
				...['key', 'Return', 'sleep', 0.3, 'key', 'Down', 'sleep', 0.1],
				...['key', 'Return', 'sleep', 0.3]
			);
			assert.equal(await run<string>('return window.box.value;'), 'two');

			await display.useMouse('mousemove', ...background, 'click', 1, 'sleep', 0.3);

			assert.deepEqual(await run<string[]>('return window.heard;'), ['pointerdown']);
		});
	});
});
