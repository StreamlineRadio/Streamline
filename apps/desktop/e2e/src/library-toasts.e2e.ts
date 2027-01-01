import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { mkdir, rename, rm, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { promisify } from 'node:util';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { silentWav } from './silent-wav.ts';
import { toastsAreInPlace } from './toasts.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
const ENVIRONMENT = { STREAMLINE_AUDIO_BACKEND: 'null' };
const ALL_MEDIA = 'all-media';
/** The deck plays one of the songs through all the tests: only a deck that plays refuses a song. */
const SONG_SECONDS = 300;
const STALL_MS = 20_000;
const LIBRARY = '[data-window-id="library-a"]';
const SONGS = `${LIBRARY} ul[aria-label="Songs"] li`;
const STATUS = `${LIBRARY} [data-library-status]`;
const TOASTS = `${LIBRARY} [data-module-toasts] [role="alert"]`;
const ICON = `${LIBRARY} button[title^="Show the"]`;
const REFUSAL = 'Every deck is playing';

type Place = { x: number; y: number; width: number; height: number };

const moduleWindow = (
	name: string,
	x: number,
	size: { width: number; height: number },
	settingsJson = '{}'
) => ({
	id: `${name}-a`,
	moduleId: `streamline.${name}`,
	title: name,
	x,
	y: 20,
	...size,
	zIndex: name === 'deck' ? 1 : 2,
	minimized: false,
	settingsJson
});

describe('the messages of the library in the app', () => {
	let app: RunningApp;
	let music: string;
	let bulk: string;
	let missing: string[];
	const environment = ENVIRONMENT;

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

	const deckState = () => storeState('deck-a', 'streamline:deck@1');
	const imports = async () => {
		const { imports: running } = await storeState('library', 'streamline:library@1');
		return Array.isArray(running) ? running : [];
	};

	const texts = (selector: string) =>
		app.ui.executeScript<string[]>(
			'return [...document.querySelectorAll(arguments[0])].map((element) => element.textContent.trim())',
			selector
		);

	const count = (selector: string) =>
		app.ui.executeScript<number>('return document.querySelectorAll(arguments[0]).length', selector);

	const middleOf = (selector: string, index = 0) =>
		app.ui.executeScript<{ x: number; y: number }>(
			`const { x, y, width, height } = document.querySelectorAll(arguments[0])[arguments[1]].getBoundingClientRect();
			return { x: x + width / 2, y: y + height / 2 };`,
			selector,
			index
		);

	const addUnhanded = (paths: string[]) =>
		app.inspect.call('rpc', {
			command: 'library_add',
			args: {
				request: {
					paths,
					folderId: ALL_MEDIA,
					beforeEntryId: null,
					keepSubfolders: false,
					asFolders: false,
					choices: []
				}
			}
		});

	/** The buttons open a native dialog, which WebDriver can't reach, so the paths come as a drop. */
	const add = async (paths: string[]) => {
		await app.inspect.call('drop_files', { paths });
		return addUnhanded(paths);
	};

	const saveLayout = (...instances: ReturnType<typeof moduleWindow>[]) =>
		app.inspect.call('rpc', {
			command: 'layout_save',
			args: {
				layout: {
					id: 'main',
					name: 'Main',
					isActive: true,
					createdAt: 0,
					updatedAt: 0,
					instances
				}
			}
		});

	const showLibrary = async (size: { width: number; height: number }, settingsJson = '{}') => {
		await saveLayout(
			moduleWindow('deck', 20, { width: 380, height: 420 }),
			moduleWindow('library', 420, size, settingsJson)
		);
		await app.ui.reload();
		await ignoreFocusLossOfTheSystem(app);
		await waitUntil(
			'the library',
			async () => (await count(`${LIBRARY} input[type="search"]`)) === 1,
			SHELL_TIMEOUT_MS
		);
	};

	const showLibraryWithSongs = async (...showArguments: Parameters<typeof showLibrary>) => {
		await showLibrary(...showArguments);
		await waitUntil('the songs', async () => (await count(SONGS)) > 0, SHELL_TIMEOUT_MS);
	};

	/** Where everything in the window is: nothing may move when a toast or the icon comes or goes. */
	const places = () =>
		app.ui.executeScript<Record<string, Place | null>>(
			`const place = (selector) => {
				const found = document.querySelector(arguments[0] + ' ' + selector);
				if (!found) return null;
				const { x, y, width, height } = found.getBoundingClientRect();
				return { x, y, width, height };
			};
			const rows = Object.fromEntries(
				[...document.querySelectorAll(arguments[0] + ' ul[aria-label="Songs"] li')]
					.slice(0, 4)
					.map((row, index) => {
						const { x, y, width, height } = row.getBoundingClientRect();
						return ['row' + index, { x, y, width, height }];
					})
			);
			const title = document.querySelector(arguments[0] + ' [data-drag-handle]').getBoundingClientRect();
			return {
				...rows,
				search: place('input[type="search"]'),
				addFiles: place('button[title="Add files"]'),
				addFolder: place('button[title="Add a folder"]'),
				menu: place('button[title="Menu"]'),
				tree: place('nav[aria-label="Folders"]'),
				list: place('[data-library-list]'),
				status: place('[data-library-status]'),
				gear: place('button[title="Settings"]'),
				titleStart: { x: title.x, y: title.y, width: 0, height: title.height }
			};`,
			LIBRARY
		);

	/** The toasts that show, once none moves, and the one count of the toasts that wait. */
	const toastsAtRest = () =>
		app.ui.executeScript<{ shown: number; waiting: string } | null>(
			`const toasts = [...document.querySelectorAll('${TOASTS.replace(' [role="alert"]', ' [data-toast-id]')}')];
			if (toasts.some((toast) => toast.getAnimations().length > 0)) return null;
			const shown = toasts.filter((toast) => getComputedStyle(toast).visibility === 'visible').length;
			const waiting = document.querySelector('${LIBRARY} [data-module-toasts] [role="presentation"] > span > [aria-hidden="true"]')?.textContent ?? '';
			return { shown, waiting };`
		);

	const waitForToasts = (shown: number, waiting = '') =>
		waitUntil(`${shown} toasts and "${waiting}" waiting`, async () => {
			const found = await toastsAtRest();
			return found?.shown === shown && found.waiting === waiting;
		});

	const hasNoRing = () =>
		app.ui.executeScript<boolean>(
			`return document.querySelector(arguments[0] + ' .toast-ring') === null;`,
			TOASTS
		);

	/** Whether the element is in sight: nothing covers its middle. */
	const isInSight = (selector: string) =>
		app.ui.executeScript<boolean>(
			`const element = document.querySelector(arguments[0]);
			const { x, y, width, height } = element.getBoundingClientRect();
			return element.contains(document.elementFromPoint(x + width / 2, y + height / 2));`,
			selector
		);

	const doubleClickSong = async (index = 0) => app.ui.doubleClick(await middleOf(SONGS, index));

	/** A file that is not there, dropped on the list: the window refuses it. */
	const dropOnList = async (file: string) =>
		app.inspect.call('drop_files', {
			paths: [file],
			at: await middleOf(`${LIBRARY} [data-library-list]`)
		});

	const NOTHING_AT = 'There is nothing at';

	/**
	 * Says the same refusal again and waits until the window has taken it: the toast starts its
	 * countdown over, with a new ring. Only the last drop counts, so one that is still on its way
	 * when the next drop comes is refused as not handed over, in a text of its own and a toast of
	 * its own.
	 */
	const sayAgain = async (file: string) => {
		await app.ui.executeScript(
			`for (const ring of document.querySelectorAll(arguments[0])) ring.dataset.counted = ''; return null;`,
			`${TOASTS} .toast-ring`
		);
		await dropOnList(file);
		await waitUntil(
			'the toast to start over',
			async () => (await count(`${TOASTS} .toast-ring:not([data-counted])`)) > 0
		);
	};

	const playTheDeck = async () => {
		await doubleClickSong();
		await waitUntil('the song in the deck', async () => (await deckState()).isReady === true);
		await app.ui.click('button[title="Play"]:enabled');
		await waitUntil('the deck to play', async () => (await deckState()).isPlaying === true);
	};

	const closeEveryToast = async () => {
		for (;;) {
			const open = await count(`${TOASTS} button[aria-label="Dismiss"]`);
			if (open === 0) break;
			await toastsAreInPlace(app.ui);
			await app.ui.click(`${TOASTS} button[aria-label="Dismiss"]`);
			await waitUntil('the toast to leave', async () => (await toastsAtRest()) !== null);
		}
		await waitUntil('no toast', async () => (await count(TOASTS)) === 0);
	};

	before(
		async () => {
			app = await startApp({ environment });
			music = path.join(app.dataDir, 'music');
			bulk = path.join(app.dataDir, 'bulk');
			await mkdir(music);
			await mkdir(bulk);
			missing = [1, 2, 3, 4, 5].map((number) =>
				path.join(app.dataDir, 'missing', `missing-${number}.wav`)
			);
			for (const title of ['Help', 'Yesterday', 'Zebra']) {
				await writeFile(path.join(music, `${title}.wav`), silentWav(SONG_SECONDS));
			}
			for (let index = 0; index < 1_000; index++) {
				await writeFile(
					path.join(bulk, `file-${String(index).padStart(4, '0')}.wav`),
					silentWav(0.05)
				);
			}
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			await showLibrary({ width: 380, height: 420 });
			const display = await app.ui.executeScript<number[]>(
				'return [window.innerWidth, window.innerHeight]'
			);
			assert.ok(display[0] >= 1000 && display[1] >= 700, `the window is ${display.join('x')}`);
			await add([music]);
			await waitUntil('the three songs', async () => (await count(SONGS)) === 3);
			await playTheDeck();
		},
		{ timeout: 180_000 }
	);

	after(async () => {
		await app?.stop();
		if (app) await rm(app.dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	it('moves nothing, the gear and the start of the title included, while a message shows and when it goes', async () => {
		const before = await places();

		await doubleClickSong(1);
		await waitUntil('the refusal', async () => (await texts(TOASTS))[0]?.includes(REFUSAL));
		await waitForToasts(1);

		assert.deepEqual(await places(), before);
		await closeEveryToast();
		assert.deepEqual(await places(), before);
	});

	it('shows one message with "+4" for the others in a window of 240x224, and keeps the status row with Stop in sight and usable', async () => {
		await showLibraryWithSongs({ width: 240, height: 224 });
		await closeEveryToast();
		await add([bulk]);
		await app.inspect.call('stall_db_writer', { ms: STALL_MS });
		await waitUntil(
			'the add to show',
			async () => (await count(`${STATUS} button`)) > 0,
			SHELL_TIMEOUT_MS
		);
		const before = await places();

		for (const file of missing) await dropOnList(file);
		await waitUntil('five messages', async () => {
			const found = await toastsAtRest();
			return found?.shown === 1 && found.waiting === '+4';
		});

		assert.deepEqual(await places(), before);
		assert.ok(await isInSight(`${STATUS} button`), 'Stop is covered');
		await app.ui.click(`${STATUS} button`);
		await waitUntil('the add to end', async () => (await imports()).length === 0, STALL_MS * 2);
		await closeEveryToast();
	});

	it('keeps the same message said again to one toast, and still shows another text next to it', async () => {
		await showLibraryWithSongs({ width: 380, height: 420 });
		await closeEveryToast();

		await dropOnList(missing[0]);
		await waitUntil('the message', async () => (await texts(TOASTS))[0]?.includes(NOTHING_AT));
		await waitForToasts(1);
		for (let again = 0; again < 3; again++) await sayAgain(missing[0]);
		await dropOnList(missing[1]);

		await waitForToasts(2);
		const said = await texts(TOASTS);
		assert.equal(said.filter((text) => text.includes('missing-1.wav')).length, 1);
		assert.equal(said.filter((text) => text.includes('missing-2.wav')).length, 1);
		await closeEveryToast();
	});

	it('shows a message of 4 lines in full with its arrow in a window of 240x224, and moves nothing under it', async () => {
		await showLibraryWithSongs({ width: 240, height: 224 });
		await closeEveryToast();
		const before = await places();

		await doubleClickSong(1);
		await waitForToasts(1);
		assert.deepEqual(await places(), before);
		await app.ui.click(`${TOASTS} button[aria-label="Show the whole message"]`);

		const { cutOff, inside } = await app.ui.executeScript<{ cutOff: boolean; inside: boolean }>(
			`const message = document.querySelector(arguments[0] + ' span[id]');
			const layer = message.closest('[data-module-toasts]').getBoundingClientRect();
			const { bottom } = message.getBoundingClientRect();
			return { cutOff: message.scrollHeight > message.clientHeight, inside: bottom <= layer.bottom };`,
			TOASTS
		);
		assert.equal(cutOff, false, 'the whole message shows');
		assert.equal(inside, true, 'the message runs past the window');
		assert.deepEqual(await places(), before);
		await closeEveryToast();
	});

	it('leaves the buttons of the messages where they are when showing one whole makes them scroll', async () => {
		await showLibraryWithSongs({ width: 380, height: 300 });
		await closeEveryToast();
		// A path so long that its whole message is taller than the window.
		const farAway = path.join(
			app.dataDir,
			...['a', 'b', 'c', 'd'].map((letter) => letter.repeat(200)),
			'missing.wav'
		);
		await dropOnList(missing[0]);
		await waitForToasts(1);
		await dropOnList(farAway);
		await waitForToasts(2);
		const columns = () =>
			app.ui.executeScript<number[]>(
				`return [...document.querySelectorAll(arguments[0] + ' button')].map(
					(button) => button.getBoundingClientRect().x
				);`,
				TOASTS
			);
		const before = await columns();

		await app.ui.click(`${TOASTS} button[aria-label="Show the whole message"]`);

		const scrolls = await app.ui.executeScript<boolean>(
			`const stack = document.querySelector(arguments[0] + ' [data-module-toasts] [role="presentation"]');
			return stack.scrollHeight > stack.clientHeight;`,
			LIBRARY
		);
		assert.equal(scrolls, true, 'the messages scroll');
		assert.deepEqual(await columns(), before);
		await closeEveryToast();
	});

	it('moves nothing in the compact view either, over rows of 24 px', async () => {
		await showLibraryWithSongs({ width: 380, height: 420 }, '{"compactView":true}');
		await closeEveryToast();
		const before = await places();
		assert.equal((before.row0 as Place).height, 24);

		await doubleClickSong(1);
		await waitUntil('the refusal', async () => (await texts(TOASTS))[0]?.includes(REFUSAL));
		await waitForToasts(1);

		assert.deepEqual(await places(), before);
		await closeEveryToast();
		assert.deepEqual(await places(), before);
	});

	it('still moves the selected song with Alt+Down after a toast was closed with the keyboard', async () => {
		await showLibraryWithSongs({ width: 380, height: 420 });
		await closeEveryToast();
		await app.ui.clickAt(await middleOf(SONGS, 0));
		await doubleClickSong(1);
		await waitForToasts(1);
		await app.ui.clickAt(await middleOf(SONGS, 0));
		const dismiss = `${TOASTS} button[aria-label="Dismiss"]`;
		await app.ui.executeScript(
			'document.querySelector(arguments[0]).focus(); return null;',
			dismiss
		);
		await app.ui.type(dismiss, KEYS.enter);
		await waitUntil('the toast to go', async () => (await count(TOASTS)) === 0);
		const firstBefore = (await texts(SONGS))[0];

		await app.ui.press(KEYS.alt, KEYS.down);

		await waitUntil('the song to move down', async () => (await texts(SONGS))[1] === firstBefore);
	});

	it(
		'says that the deck went away when it leaves the layout while a song still loads into it, with nothing moving',
		{ skip: process.platform === 'win32' && 'a file that hangs is a named pipe here' },
		async () => {
			const hung = path.join(app.dataDir, 'Hung.wav');
			await writeFile(hung, silentWav(SONG_SECONDS));
			await add([hung]);
			await waitUntil('the add to end', async () => (await imports()).length === 0);
			await rm(hung);
			await promisify(execFile)('mkfifo', [hung]);
			const size = { width: 380, height: 420 };
			await saveLayout(
				{ ...moduleWindow('deck', 20, size), id: 'deck-b' },
				moduleWindow('library', 420, size)
			);
			await app.ui.reload();
			await ignoreFocusLossOfTheSystem(app);
			await waitUntil('the songs', async () => (await count(SONGS)) > 0, SHELL_TIMEOUT_MS);
			await app.ui.type(`${LIBRARY} input[type="search"]`, 'hung');
			await waitUntil('the song', async () => {
				const songs = await texts(SONGS);
				return songs.length === 1 && songs[0].startsWith('Hung');
			});
			await closeEveryToast();
			const before = await places();
			await doubleClickSong();
			await waitUntil(
				'the load',
				async () =>
					(await storeState('deck-b', 'streamline:deck@1')).loadingFile === path.basename(hung)
			);
			assert.deepEqual(await texts(TOASTS), []);

			await saveLayout(moduleWindow('library', 420, size));

			await waitForToasts(1);
			assert.match(
				(await texts(TOASTS))[0],
				/The deck went away before Hung was in it, so the song didn't load\./
			);
			assert.deepEqual(await places(), before);
			await rm(hung);
			await closeEveryToast();
		}
	);

	describe('a disk that is not there', () => {
		it('stays as a toast without a countdown, folds into an icon with its X, shows again with the icon, and both go with Stop', async () => {
			await showLibraryWithSongs({ width: 380, height: 420 });
			await closeEveryToast();
			await add([bulk]);
			await app.inspect.call('stall_db_writer', { ms: STALL_MS });
			await waitUntil('the add to be pending', async () => (await imports()).length === 1);
			await app.stop({ keepData: true });
			await rename(bulk, `${bulk}-moved`);
			app = await startApp({ environment, dataDir: app.dataDir });
			await waitUntil('the songs', async () => (await count(SONGS)) > 0, SHELL_TIMEOUT_MS);
			await ignoreFocusLossOfTheSystem(app);

			await waitUntil('the problem', async () =>
				(await texts(TOASTS)).some((text) => text.includes("The disk with these files isn't there"))
			);
			await waitForToasts(1);
			assert.ok(await hasNoRing(), 'a problem that lasts has no countdown');
			const withToast = await places();
			assert.equal(await count(ICON), 0);

			await app.ui.click(`${TOASTS} button[aria-label="Hide"]`);
			await waitUntil('the icon', async () => (await count(ICON)) === 1);
			await waitUntil('no toast', async () => (await count(TOASTS)) === 0);
			assert.deepEqual(await places(), withToast);

			await app.ui.click(ICON);
			await waitUntil('the toast again', async () => (await count(TOASTS)) === 1);
			await waitForToasts(1);
			assert.equal(await count(ICON), 0);
			await app.ui.click(`${TOASTS} button[aria-label="Hide"]`);
			await waitUntil('the icon', async () => (await count(ICON)) === 1);

			await app.ui.click(`${STATUS} button`);

			await waitUntil('the icon to go', async () => (await count(ICON)) === 0);
			await waitUntil('no toast', async () => (await count(TOASTS)) === 0);
			assert.deepEqual(await imports(), []);
		});
	});
});
