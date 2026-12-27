import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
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
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		display?.stop();
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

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
		await display.useMouse('mousemove', ...list, 'sleep', 0.3, 'click', 1, 'sleep', 0.5);
		await pretendToDrag();

		await display.useMouse('mousemove', ...deck, 'sleep', 0.1, 'click', 1, 'sleep', 0.1);

		await assertNothingLoads();
	});

	it('go nowhere when the user drags with the middle button', async () => {
		await display.useMouse('mousemove', ...row, 'sleep', 0.3, 'mousedown', 2, 'sleep', 0.1);
		await pretendToDrag();

		await display.useMouse('mousemove', ...deck, 'sleep', 0.1, 'mouseup', 2, 'sleep', 0.1);

		await assertNothingLoads();
	});

	it('go to the deck when the user drags them there after that', async () => {
		await display.useMouse('mousemove', ...row, 'sleep', 0.3, 'mousedown', 1, 'sleep', 0.1);
		await display.useMouse('mousemove', row[0] + 60, row[1] + 60, 'mousemove', ...deck);
		await waitUntil('the mark on the deck', isMarked);
		await display.useMouse('mouseup', 1);

		await waitUntil('the song in the deck', async () => (await deckTitle()) === 'one');
	});
});
