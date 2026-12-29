import assert from 'node:assert/strict';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, beforeEach, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { moduleScript, packModule } from './module-package.ts';
import { silentWav } from './silent-wav.ts';
import { putSystemMouseAside, whileShiftIsHeld } from './system-keys.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
const LIBRARY_INTERFACE = 'streamline:library@1';
const QUEUE = 'com.example.queue';
/** The same page, in a module that did not ask to read the library. */
const BLIND_QUEUE = 'com.example.blind';
/** For what must not happen. Longer than the app waits for the page after the user let go. */
const NOTHING_MS = 1200;

const moduleWindow = (
	id: string,
	moduleId: string,
	place: { x: number; y: number; width: number; height: number },
	zIndex: number
) => ({ id, moduleId, title: '', ...place, zIndex, minimized: false, settingsJson: '{}' });

interface Point {
	x: number;
	y: number;
}

interface Shown {
	songIds: string[];
	heard: string[];
	lastDrop: { x: number; y: number; fromHere: boolean } | null;
	errors: string[];
}

describe('songs that the user drags between windows, in the real app', () => {
	let dataDir: string;
	let app: RunningApp;
	const songIds: Record<string, string> = {};

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);

	/** Keeps what the module in each window told the window around it last. */
	const listenToModules = () =>
		run(
			`window.shownIn = {};
			window.addEventListener('message', ({ source, data }) => {
				const frame = [...document.querySelectorAll('iframe')].find(
					(candidate) => candidate.contentWindow === source
				);
				const windowId = frame?.closest('[data-window-id]').dataset.windowId;
				if (windowId && data.shown) window.shownIn[windowId] = data.shown;
			});
			return null;`
		);
	const shownIn = (windowId: string) =>
		waitUntil(
			`the module in ${windowId}`,
			() => run<Shown | null>('return window.shownIn[arguments[0]] ?? null;', windowId),
			SHELL_TIMEOUT_MS
		);
	const tellModule = (windowId: string, message: object) =>
		run(
			`document.querySelector('[data-window-id="' + arguments[0] + '"] iframe')
				.contentWindow.postMessage(arguments[1], '*');
			return null;`,
			windowId,
			message
		);
	const waitForQueue = (windowId: string, ...titles: string[]) =>
		waitUntil(`${titles.join(', ') || 'nothing'} in ${windowId}`, async () => {
			const queued = (await shownIn(windowId)).songIds;
			return String(queued) === String(titles.map((title) => songIds[title]));
		});

	const deckState = async () => {
		const entries = await app.inspect.call<unknown[]>('store_dump');
		const entry = entries.find(
			(candidate) =>
				isRecord(candidate) &&
				candidate.instance === 'deck-1' &&
				candidate.interface === 'streamline:deck@1'
		);
		return isRecord(entry) && isRecord(entry.state) ? entry.state : {};
	};
	const deckTitle = async () => {
		const { currentSong } = await deckState();
		return isRecord(currentSong) ? currentSong.title : null;
	};
	const waitForDeck = (title: string) =>
		waitUntil(`${title} in the deck`, async () => {
			const { isReady } = await deckState();
			return isReady === true && (await deckTitle()) === title;
		});
	const deckCommand = (command: string) =>
		app.inspect.call('rpc', { command, args: { deckId: 'deck-1' } });

	/** A place in a window, in viewport pixels from its middle. */
	const inWindow = (windowId: string, moved: Point = { x: 0, y: 0 }) =>
		run<Point>(
			`const { x, y, width, height } = document
				.querySelector('[data-window-id="' + arguments[0] + '"] :is([data-deck-window], iframe)')
				.getBoundingClientRect();
			return { x: x + width / 2 + arguments[1].x, y: y + height / 2 + arguments[1].y };`,
			windowId,
			moved
		);
	const songRow = (title: string) =>
		run<Point>(
			`const row = [...document.querySelectorAll('[data-window-id="library-1"] [data-song-row]')]
				.find((element) => element.textContent.trim().startsWith(arguments[0]));
			const { x, y, width, height } = row.getBoundingClientRect();
			return { x: x + width / 2, y: y + height / 2 };`,
			title
		);
	/** The row of a song in a queue, whose rows are 24 pixels high below its border of 2. */
	const queueRow = (windowId: string, index: number) =>
		run<Point>(
			`const { x, y } = document
				.querySelector('[data-window-id="' + arguments[0] + '"] iframe').getBoundingClientRect();
			return { x: x + 40, y: y + 14 + 24 * arguments[1] };`,
			windowId,
			index
		);

	/** The label at the pointer, with where it is. */
	const label = () =>
		run<{ text: string; left: number; top: number; right: number; bottom: number } | null>(
			`const shown = document.querySelector('[data-song-drag-label]');
			if (!shown) return null;
			const { left, top, right, bottom } = shown.getBoundingClientRect();
			return { text: shown.textContent.trim(), left, top, right, bottom };`
		);
	const waitForLabel = (text: string) =>
		waitUntil(`the label ${text}`, async () => (await label())?.text === text);
	const assertNoLabel = async () => assert.equal(await label(), null);

	const isMarked = () =>
		run<boolean>(`return document.querySelector('[data-takes-songs]') !== null;`);
	const deckToasts = () =>
		run<string[]>(
			`return [...document.querySelectorAll('[data-window-id="deck-1"] [data-toast-id]:not([inert])')]
				.map(({ textContent }) => textContent.trim());`
		);
	/** Where everything in the window of the deck is. */
	const deckPlaces = () =>
		run<string>(
			`return JSON.stringify([...document.querySelectorAll('[data-window-id="deck-1"] :is(button, [data-testid])')]
				.map((element) => element.getBoundingClientRect()));`
		);

	/** Lets songs go where they must do nothing, and checks that the deck keeps what it has. */
	async function assertNothingLoads(drag: () => Promise<unknown>) {
		const title = await deckTitle();
		await drag();
		await sleep(NOTHING_MS);
		assert.equal(await deckTitle(), title);
		assert.equal(await isMarked(), false);
	}

	before(
		async () => {
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			const music = path.join(dataDir, 'music');
			await mkdir(music);
			for (const title of ['one', 'two', 'three', 'four']) {
				await writeFile(path.join(music, `${title}.wav`), silentWav(60));
			}
			const ui = { 'index.js': moduleScript('queue') };
			await writeFile(
				path.join(dataDir, 'queue.slplugin'),
				packModule(QUEUE, ui, { controls: [LIBRARY_INTERFACE] })
			);
			await writeFile(path.join(dataDir, 'blind.slplugin'), packModule(BLIND_QUEUE, ui));
			app = await startApp({
				dataDir,
				environment: { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: 'en' }
			});
			await putSystemMouseAside();
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			for (const name of ['queue', 'blind']) {
				await app.inspect.call('load_module', { path: path.join(dataDir, `${name}.slplugin`) });
			}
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
							moduleWindow(
								'library-1',
								'streamline.library',
								{ x: 16, y: 16, width: 380, height: 420 },
								1
							),
							moduleWindow(
								'deck-1',
								'streamline.deck',
								{ x: 410, y: 16, width: 420, height: 300 },
								2
							),
							moduleWindow('queue-1', QUEUE, { x: 850, y: 16, width: 300, height: 200 }, 3),
							moduleWindow('queue-2', QUEUE, { x: 850, y: 230, width: 300, height: 200 }, 4),
							moduleWindow('blind-1', BLIND_QUEUE, { x: 410, y: 340, width: 300, height: 100 }, 5)
						]
					}
				}
			});
			await app.ui.reload();
			await listenToModules();
			for (const windowId of ['queue-1', 'queue-2', 'blind-1']) await shownIn(windowId);

			const paths = ['one', 'two', 'three', 'four'].map((title) =>
				path.join(music, `${title}.wav`)
			);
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
			const { items } = await waitUntil('the songs', async () => {
				const page = await app.inspect.call<{ items: { songId: string; title: string }[] }>('rpc', {
					command: 'library_page',
					args: { folderId: 'all-media', text: '', offset: 0 }
				});
				return page.items.length === 4 && page;
			});
			for (const { title, songId } of items) songIds[title] = songId;
			await waitUntil('their rows', async () =>
				run<boolean>(
					`return document.querySelectorAll('[data-window-id="library-1"] [data-song-row]').length === 4;`
				)
			);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	beforeEach(() => app.ui.movePointer({ x: 5, y: 700 }));

	describe('from the Library to a Deck', () => {
		it('loads the song into an empty deck, which shows that it takes it and moves nothing', async () => {
			const before = await deckPlaces();
			await app.ui.drag(await songRow('one'), await inWindow('deck-1'), {
				async beforeLettingGo() {
					await waitUntil('the mark on the deck', isMarked);
					assert.equal(await deckPlaces(), before);
					assert.equal((await label())?.text, 'one');
				}
			});

			await waitForDeck('one');
			assert.equal(await isMarked(), false);
			await assertNoLabel();
			assert.equal((await deckState()).isPlaying, false);
		});

		it('loads the first of several songs, without a message', async () => {
			await app.ui.clickAt(await songRow('two'));
			await app.ui.clickAt(await songRow('three'), { modifiers: ['shift'] });

			await app.ui.drag(await songRow('two'), await inWindow('deck-1'), {
				beforeLettingGo: () => waitForLabel('2 songs')
			});

			await waitForDeck('three');
			assert.deepEqual(await deckToasts(), []);
		});

		it('does nothing after Escape', () =>
			assertNothingLoads(async () => {
				await app.ui.drag(await songRow('one'), await inWindow('deck-1'), {
					async beforeLettingGo() {
						await waitUntil('the mark on the deck', isMarked);
						assert.notEqual(await label(), null);
						await app.ui.press(KEYS.escape);
						await waitUntil('no mark', async () => !(await isMarked()));
						await assertNoLabel();
					}
				});
			}));

		it('does nothing when they are let go beside a window', () =>
			assertNothingLoads(async () => {
				await app.ui.drag(
					await songRow('one'),
					{ x: 640, y: 700 },
					{
						beforeLettingGo: () => waitForLabel('one')
					}
				);
				await assertNoLabel();
			}));

		it('has a label beside the pointer that catches nothing, and stays in the window at its edges', async () => {
			const { width, height } = await run<{ width: number; height: number }>(
				'return { width: innerWidth, height: innerHeight };'
			);
			const corner = { x: width - 2, y: height - 2 };
			const places: [Point, (shown: NonNullable<Awaited<ReturnType<typeof label>>>) => boolean][] =
				[
					[{ x: 640, y: 480 }, ({ left, top }) => left > 640 && top > 480],
					[corner, ({ right, bottom }) => right < corner.x && bottom < corner.y]
				];
			for (const [place, isBeside] of places) {
				await app.ui.drag(await songRow('one'), place, {
					async beforeLettingGo() {
						await waitForLabel('one');
						const shown = (await label())!;
						assert.ok(isBeside(shown), JSON.stringify({ place, shown }));
						const under = await run<boolean>(
							`const { x, y } = arguments[0];
							return document.elementsFromPoint(x, y).some((element) => element.closest('[data-song-drag-label]'));`,
							{ x: shown.left + 5, y: shown.top + 5 }
						);
						assert.equal(under, false);
						const scrolls = await run<boolean>(
							`const { scrollWidth, scrollHeight } = document.documentElement;
							return scrollWidth > innerWidth || scrollHeight > innerHeight;`
						);
						assert.equal(scrolls, false);
					}
				});
				await assertNoLabel();
			}
		});

		it('has the label inside the Library too, with the line where the songs would go', async () => {
			const [from, to] = [await songRow('one'), await songRow('four')];
			await app.ui.drag(from, to, {
				async beforeLettingGo() {
					await waitForLabel('one');
					assert.equal(
						await run(`return document.querySelector('[data-drop-line]') !== null;`),
						true
					);
					await app.ui.press(KEYS.escape);
					await assertNoLabel();
				}
			});
		});

		it('is refused by a playing deck, as a file is, also over the message about it', async () => {
			await deckCommand('deck_play');
			await waitUntil('the deck to play', async () => (await deckState()).isPlaying === true);

			await app.ui.drag(await songRow('one'), await inWindow('deck-1'), {
				beforeLettingGo: async () => assert.equal(await isMarked(), false)
			});
			const [refusal] = await waitUntil('the message', async () => {
				const toasts = await deckToasts();
				return toasts.length > 0 && toasts;
			});
			assert.match(refusal, /The deck is playing/);
			assert.equal(await deckTitle(), 'three');

			const overMessage = await run<Point>(
				`const { x, y, height } = document
					.querySelector('[data-window-id="deck-1"] [data-toast-id]').getBoundingClientRect();
				return { x: x + 20, y: y + height / 2 };`
			);
			await app.ui.drag(await songRow('one'), overMessage, { modifiers: ['shift'] });
			await waitForDeck('one');
			await waitUntil('it to play', async () => (await deckState()).isPlaying === true);
			await deckCommand('deck_pause');
			await waitUntil('it to pause', async () => (await deckState()).isPlaying === false);
		});
	});

	describe('between the windows of modules', () => {
		it('goes from the Library into a queue, all of them in the order of the list', async () => {
			await app.ui.clickAt(await songRow('two'));
			await app.ui.clickAt(await songRow('three'), { modifiers: ['ctrl'] });

			await app.ui.drag(await songRow('two'), await inWindow('queue-1', { x: -20, y: 10 }));

			await waitForQueue('queue-1', 'three', 'two');
			const { heard, lastDrop } = await shownIn('queue-1');
			assert.deepEqual(heard, ['over', 'left', 'dropped']);
			const { x, y } = await inWindow('queue-1', { x: -20, y: 10 });
			const corner = await run<Point>(
				`const { x, y } = document.querySelector('[data-window-id="queue-1"] iframe')
					.getBoundingClientRect(); return { x, y };`
			);
			assert.ok(Math.abs(lastDrop!.x - (x - corner.x)) <= 1, JSON.stringify(lastDrop));
			assert.ok(Math.abs(lastDrop!.y - (y - corner.y)) <= 1, JSON.stringify(lastDrop));
			assert.equal(lastDrop!.fromHere, false);
			assert.deepEqual((await shownIn('queue-2')).heard, []);
		});

		it('goes from one queue to the other, which shows it on the way', async () => {
			await app.ui.drag(await queueRow('queue-1', 1), await inWindow('queue-2'), {
				async beforeLettingGo() {
					await waitUntil('the other queue to hear of it', async () =>
						(await shownIn('queue-2')).heard.includes('over')
					);
					await waitForLabel('two');
				}
			});
			await waitUntil('no label', async () => (await label()) === null);

			await waitForQueue('queue-2', 'two');
			await waitForQueue('queue-1', 'three', 'two');
			const { heard, lastDrop } = await shownIn('queue-2');
			assert.deepEqual(heard, ['over', 'left', 'dropped']);
			assert.equal(lastDrop!.fromHere, false);
		});

		it('goes from a queue to the deck, with the keys of the drop', async () => {
			const [row, deck] = [await queueRow('queue-2', 0), await inWindow('deck-1')];
			await whileShiftIsHeld(() =>
				app.ui.drag(row, deck, {
					modifiers: ['shift'],
					beforeLettingGo: () => waitUntil('the mark on the deck', isMarked)
				})
			);

			await waitForDeck('two');
			await waitUntil('it to play', async () => (await deckState()).isPlaying === true);
		});

		it('is refused by a deck that plays when only the page says that Shift is held', async () => {
			// WebKitGTK tells the app about the keys as they were at the last key.
			await app.ui.press(KEYS.escape);
			await tellModule('queue-1', { lieAboutShift: true });

			await app.ui.drag(await queueRow('queue-1', 0), await inWindow('deck-1'));

			await waitUntil('the refusal', async () => (await deckToasts()).length > 0);
			assert.equal(await deckTitle(), 'two');
			assert.equal((await deckState()).isPlaying, true);
			await deckCommand('deck_pause');
			await waitUntil('it to pause', async () => (await deckState()).isPlaying === false);
		});

		it('stays within a queue, which hears that the song is its own', async () => {
			await app.ui.drag(await queueRow('queue-1', 0), await inWindow('queue-1', { x: 0, y: 40 }));

			await waitForQueue('queue-1', 'three', 'two', 'three');
			assert.equal((await shownIn('queue-1')).lastDrop!.fromHere, true);
		});

		it('is not of the queue itself when the same song comes from the Library, after Escape', async () => {
			await app.ui.drag(await queueRow('queue-1', 0), await inWindow('queue-1', { x: 0, y: 40 }), {
				beforeLettingGo: () => app.ui.press(KEYS.escape)
			});
			await app.ui.clickAt(await songRow('three'));
			await app.ui.drag(await songRow('three'), await inWindow('queue-1', { x: 0, y: 40 }));

			await waitForQueue('queue-1', 'three', 'two', 'three', 'three');
			assert.equal((await shownIn('queue-1')).lastDrop!.fromHere, false);
		});

		it('does nothing after Escape', () =>
			assertNothingLoads(async () => {
				await app.ui.drag(await queueRow('queue-1', 0), await inWindow('deck-1'), {
					async beforeLettingGo() {
						await waitUntil('the mark on the deck', isMarked);
						assert.notEqual(await label(), null);
						await app.ui.press(KEYS.escape);
						await waitUntil('no mark', async () => !(await isMarked()));
						await assertNoLabel();
					}
				});
			}));

		it('does nothing when they are let go beside a window', () =>
			assertNothingLoads(async () => {
				await app.ui.drag(
					await queueRow('queue-1', 0),
					{ x: 640, y: 700 },
					{
						beforeLettingGo: () => waitForLabel('three')
					}
				);
				await waitUntil('no label', async () => (await label()) === null);
			}));

		it('has a label with how many songs it is when the module drags several', async () => {
			await tellModule('queue-1', { dragAll: true });
			await app.ui.drag(
				await queueRow('queue-1', 0),
				{ x: 640, y: 700 },
				{
					beforeLettingGo: () => waitForLabel('4 songs')
				}
			);
			await tellModule('queue-1', { dragAll: false });
		});

		it('refuses a drag that the page only pretends', () =>
			assertNothingLoads(async () => {
				const deck = await inWindow('deck-1');
				await app.ui.movePointer(await inWindow('queue-1'));
				const middle = await inWindow('queue-1');
				await tellModule('queue-1', {
					pretendTo: { x: deck.x - middle.x + 150, y: deck.y - middle.y + 85 }
				});
				await app.ui.movePointer(deck);
				await waitUntil('the refusal', async () =>
					(await shownIn('queue-1')).errors.includes('denied')
				);
			}));

		it('tells nothing to a module that may not read the library', async () => {
			await app.ui.drag(await songRow('one'), await inWindow('blind-1'));
			await sleep(NOTHING_MS);

			const { songIds: queued, heard, errors } = await shownIn('blind-1');
			assert.deepEqual({ queued, heard, errors }, { queued: [], heard: [], errors: ['denied'] });
		});

		it('stays within the window of a module that is popped out, where it does the same', async () => {
			const [mainWindow] = await app.ui.windows();
			await app.inspect.call('pop_out_module', { instanceId: 'queue-2', moduleId: QUEUE });
			const ownWindow = await waitUntil('its window', async () =>
				(await app.ui.windows()).find((handle) => handle !== mainWindow)
			);
			await app.ui.switchToWindow(ownWindow);
			try {
				await waitUntil('its page', () =>
					run<boolean>(`return document.readyState === 'complete';`)
				);
				await listenToModules();
				await shownIn('queue-2');
				await tellModule('queue-2', { add: songIds.one });
				await waitForQueue('queue-2', 'one');

				await app.ui.drag(await queueRow('queue-2', 0), await inWindow('queue-2'), {
					beforeLettingGo: () => waitForLabel('one')
				});

				await waitForQueue('queue-2', 'one', 'one');
				await assertNoLabel();
				assert.deepEqual((await shownIn('queue-2')).errors, []);
			} finally {
				await app.ui.switchToWindow(mainWindow);
			}
		});

		it('does nothing when the module goes away on the way', () =>
			assertNothingLoads(async () => {
				await app.ui.drag(await queueRow('queue-1', 0), await inWindow('deck-1'), {
					async beforeLettingGo() {
						await waitUntil('the mark on the deck', isMarked);
						await app.inspect.call('rpc', {
							command: 'module_set_enabled',
							args: { moduleId: QUEUE, enabled: false }
						});
						await waitUntil('no mark', async () => !(await isMarked()));
						await assertNoLabel();
					}
				});
			}));
	});
});
