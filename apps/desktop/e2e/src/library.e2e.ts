import assert from 'node:assert/strict';
import { chmod, mkdir, rename, rm, stat, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { isDeepStrictEqual } from 'node:util';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { dialogsArePlaced } from './dialogs.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { silentWav, taggedSilentWav } from './silent-wav.ts';
import { toastsAreInPlace } from './toasts.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
const SONG_SECONDS = 30;
const SHORT_SONG_SECONDS = 0.05;
const ROW_HEIGHT = 44;
const PAGE_SIZE = 200;
const STALL_MS = 8_000;
/** Long enough for the list to scroll several rows before the frame is drawn. */
const LATE_FRAME_MS = 300;
const ENVIRONMENT = { STREAMLINE_AUDIO_BACKEND: 'null' };
/** The key codes of Enter and Escape for WebDriver. */
const ENTER = '\uE007';
const ESCAPE = '\uE00C';
/** The key codes of Left and Right for WebDriver. */
const ARROW_LEFT = '\uE012';
const ARROW_RIGHT = '\uE014';
const ALL_MEDIA = 'all-media';

const moduleWindow = (name: string, x: number, zIndex: number) => ({
	id: `${name}-a`,
	moduleId: `streamline.${name}`,
	title: name,
	x,
	y: 20,
	width: 380,
	height: 420,
	zIndex,
	minimized: false,
	settingsJson: '{}'
});

interface Item {
	entryId: number;
	songId: string;
	title: string;
	path: string;
}

interface Page {
	items: Item[];
	total: number;
}

type Place = { x: number; y: number; width: number; height: number };
type Cut = { cut: boolean };

describe('the library in the app', () => {
	let app: RunningApp;
	let music: string;
	let bulk: string;
	let many: string;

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

	const deckTitle = async () => {
		const { currentSong } = await deckState();
		return isRecord(currentSong) ? currentSong.title : null;
	};

	const page = (text: string, offset: number) =>
		app.inspect.call<Page>('rpc', {
			command: 'library_page',
			args: { folderId: ALL_MEDIA, text, offset }
		});

	const addUnhanded = (paths: string[], beforeEntryId: number | null = null) =>
		app.inspect.call('rpc', {
			command: 'library_add',
			args: {
				request: {
					paths,
					folderId: ALL_MEDIA,
					beforeEntryId,
					keepSubfolders: false,
					asFolders: false,
					choices: []
				}
			}
		});

	/** The buttons open a native dialog, which WebDriver can't reach, so the paths come as a drop. */
	const add = async (paths: string[], beforeEntryId: number | null = null) => {
		await app.inspect.call('drop_files', { paths });
		return addUnhanded(paths, beforeEntryId);
	};

	/** The text of every element that matches, such as of every row in the list of songs. */
	const texts = (selector: string) =>
		app.ui.executeScript<string[]>(
			'return [...document.querySelectorAll(arguments[0])].map((element) => element.textContent.trim())',
			selector
		);

	const MENU_ITEMS = '[role="menu"] [role="menuitem"]';
	const LIBRARY = '[data-window-id="library-a"]';
	const SONGS = `${LIBRARY} ul[aria-label="Songs"] li`;
	const TOASTS = `${LIBRARY} [data-module-toasts] [role="alert"]`;
	const STATUS = `${LIBRARY} [data-library-status]`;
	const STATUS_TEXT = `${STATUS} p`;

	const waitForSongs = (...titles: string[]) =>
		waitUntil(`the songs ${titles.join(', ')}`, async () => {
			const rows = await texts(SONGS);
			return (
				rows.length === titles.length && rows.every((row, index) => row.startsWith(titles[index]))
			);
		});

	const waitForFirstSongs = (...titles: string[]) =>
		waitUntil(`the songs ${titles.join(', ')} at the top`, async () => {
			const rows = await texts(SONGS);
			return titles.every((title, index) => rows[index]?.startsWith(title));
		});

	const waitForStatus = (expected: RegExp) =>
		waitUntil(`the status ${expected}`, async () =>
			expected.test((await texts(STATUS_TEXT))[0] ?? '')
		);

	/** The middle of the row of the song with this title, in viewport pixels. */
	const rowMiddle = (title: string) =>
		app.ui.executeScript<{ x: number; y: number }>(
			`const row = [...document.querySelectorAll(arguments[0])]
				.find((element) => element.textContent.trim().startsWith(arguments[1]));
			const { x, y, width, height } = row.getBoundingClientRect();
			return { x: x + width / 2, y: y + height / 2 };`,
			SONGS,
			title
		);

	const doubleClickSong = async (title: string) => app.ui.doubleClick(await rowMiddle(title));

	/** Scrolls the list and waits for the next frame, which brings the scroll event and with it the rows. */
	const scrollListTo = (scrollTop: number) =>
		app.ui.executeScript(
			`document.querySelector(arguments[0]).scrollTop = arguments[1];
			return new Promise((resolve) => requestAnimationFrame(() => resolve(null)));`,
			`${LIBRARY} [data-library-list]`,
			scrollTop
		);

	/** The start of the title, which stays where it is when a toast or the icon comes or goes. */
	const titleStart = () =>
		app.ui.executeScript<{ x: number; y: number }>(
			`const { x, y } = document.querySelector(arguments[0] + ' [data-drag-handle]').getBoundingClientRect();
			return { x, y };`,
			LIBRARY
		);

	/** Where the controls of the window are: they must not move when a message or the progress comes and goes. */
	const places = () =>
		app.ui.executeScript<Record<string, Place>>(
			`const place = (selector) => {
				const { x, y, width, height } = document.querySelector(selector).getBoundingClientRect();
				return { x, y, width, height };
			};
			return {
				search: place(arguments[0] + ' input[type="search"]'),
				addFiles: place(arguments[0] + ' button[title="Add files"]'),
				addFolder: place(arguments[0] + ' button[title="Add a folder"]'),
				menu: place(arguments[0] + ' button[title="Menu"]'),
				list: place(arguments[0] + ' [data-library-list]'),
				firstRow: place(arguments[0] + ' ul[aria-label="Songs"] li'),
				tree: place(arguments[0] + ' nav[aria-label="Folders"]'),
				status: place(arguments[0] + ' [data-library-status]'),
				gear: place(arguments[0] + ' button[title="Settings"]')
			};`,
			LIBRARY
		);

	const SELECTED = `${SONGS} button[aria-pressed="true"]`;
	const LINE = `${LIBRARY} [data-drop-line]`;
	const LIBRARY_TITLE = `${LIBRARY} [data-drag-handle]`;
	const DECK_TITLE = '[data-window-id="deck-a"] [data-drag-handle]';

	/** The titles of the first `count` songs of the list, as the host has them. */
	const firstTitles = async (count: number) =>
		(await page('', 0)).items.slice(0, count).map((item) => item.title);

	const waitForSelected = (...titles: string[]) =>
		waitUntil(`${titles.join(', ')} to be selected`, async () => {
			const rows = await texts(SELECTED);
			return rows.length === titles.length && rows.every((row, i) => row.startsWith(titles[i]));
		});

	/** The ring of the first selected row, which stays the same while the pointer is over the row. */
	const selectedRing = () =>
		app.ui.executeScript<string>(
			'return getComputedStyle(document.querySelector(arguments[0])).boxShadow;',
			SELECTED
		);

	const waitForRing = (ring: string) =>
		waitUntil('the ring of a library in focus', async () => (await selectedRing()) === ring);

	const waitForOtherRing = (ring: string) =>
		waitUntil('the ring of a library out of focus', async () => (await selectedRing()) !== ring);

	/** The middle of the visible menu item, dialog button or other element with this text, if there is one. */
	const middleOfText = (selector: string, text: string) =>
		app.ui.executeScript<{ x: number; y: number } | null>(
			`const found = [...document.querySelectorAll(arguments[0])]
				.find((element) => element.textContent.trim() === arguments[1]);
			if (!found) return null;
			const { x, y, width, height } = found.getBoundingClientRect();
			return { x: x + width / 2, y: y + height / 2 };`,
			selector,
			text
		);

	const clickText = async (selector: string, text: string) => {
		await waitUntil(`${text} in ${selector}`, () => middleOfText(selector, text));
		await dialogsArePlaced(app.ui);
		const middle = await waitUntil(`${text} in ${selector}`, () => middleOfText(selector, text));
		await app.ui.clickAt(middle);
	};

	const lineAt = () =>
		app.ui.executeScript<{ y: number; top: string } | null>(
			`const line = document.querySelector(arguments[0]);
			if (!line) return null;
			const { y, height } = line.getBoundingClientRect();
			return { y: y + height / 2, top: line.style.top };`,
			LINE
		);

	/**
	 * Presses a pointer at `from` and moves it to `to`, with pointer events that the page dispatches
	 * itself, and gives back what lets go of it. The mouse of the display is not used: the apps of
	 * the other test files run at the same time on the same display, and when their windows open or
	 * close, or after a key press, the page gets a mouse move from where the mouse of the display
	 * is. The drag would follow it, so the page drops those moves until the pointer is let go.
	 */
	const dragTo = async (from: { x: number; y: number }, to: { x: number; y: number }) => {
		const dispatch = (event: { type: string; x: number; y: number; ctrlKey?: boolean }) =>
			app.ui.executeScript(
				`const { type, x, y, ctrlKey = false } = arguments[0];
				const target = document.elementFromPoint(x, y) ?? document;
				target.dispatchEvent(new PointerEvent(type, {
					bubbles: true, cancelable: true, composed: true, view: window,
					pointerId: 7, pointerType: 'mouse', isPrimary: true, ctrlKey,
					button: 0, buttons: type === 'pointerup' ? 0 : 1, clientX: x, clientY: y
				}));
				return null;`,
				event
			);
		const STEPS = 10;
		await app.ui.executeScript(
			`window.dropSystemMove = (event) => {
				if (event.isTrusted) event.stopImmediatePropagation();
			};
			window.addEventListener('pointermove', window.dropSystemMove, true);
			return null;`
		);
		await dispatch({ type: 'pointerdown', ...from });
		for (let step = 1; step <= STEPS; step++) {
			await dispatch({
				type: 'pointermove',
				x: from.x + ((to.x - from.x) * step) / STEPS,
				y: from.y + ((to.y - from.y) * step) / STEPS
			});
		}
		return async ({ ctrlKey = false }: { ctrlKey?: boolean } = {}) => {
			await dispatch({ type: 'pointerup', ...to, ctrlKey });
			await app.ui.executeScript(
				`window.removeEventListener('pointermove', window.dropSystemMove, true);
				return null;`
			);
		};
	};

	/**
	 * Drags from `from` to `to`, runs `whileHeld` with the pointer held there, and drops. When
	 * `whileHeld` fails, Escape ends the drag before the pointer goes up, so nothing moves and the
	 * tests after this one find the list as it was.
	 */
	const dragAndHold = async (
		from: { x: number; y: number },
		to: { x: number; y: number },
		whileHeld: () => Promise<void>
	) => {
		const drop = await dragTo(from, to);
		try {
			await whileHeld();
		} catch (err) {
			try {
				await app.ui.press(KEYS.escape);
			} finally {
				await drop();
			}
			throw err;
		}
		await drop();
	};

	const listPlace = () =>
		app.ui.executeScript<Place & { scrollTop: number }>(
			`const list = document.querySelector(arguments[0]);
			const { x, y, width, height } = list.getBoundingClientRect();
			return { x, y, width, height, scrollTop: list.scrollTop };`,
			`${LIBRARY} [data-library-list]`
		);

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

	const reloadPage = async () => {
		await app.ui.reload();
		await ignoreFocusLossOfTheSystem(app);
	};

	const writeSongs = async (folder: string, count: number) => {
		await mkdir(folder);
		const song = silentWav(SHORT_SONG_SECONDS);
		for (let index = 0; index < count; index++) {
			await writeFile(path.join(folder, `file-${String(index).padStart(4, '0')}.wav`), song);
		}
	};

	before(
		async () => {
			app = await startApp({ environment: ENVIRONMENT });
			music = path.join(app.dataDir, 'music');
			bulk = path.join(app.dataDir, 'bulk');
			many = path.join(app.dataDir, 'many');
			await mkdir(music);
			await writeFile(path.join(music, 'Help.wav'), silentWav(SONG_SECONDS));
			await writeFile(path.join(music, 'Yesterday.wav'), silentWav(SONG_SECONDS));
			await writeSongs(many, PAGE_SIZE + 50);
			await writeSongs(bulk, 1_000);
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			await saveLayout(moduleWindow('deck', 20, 1), moduleWindow('library', 420, 2));
			await reloadPage();
			await waitUntil(
				'the empty library',
				async () => (await texts(LIBRARY))[0]?.includes('No songs yet'),
				SHELL_TIMEOUT_MS
			);
		},
		{ timeout: 180_000 }
	);

	after(async () => {
		await app?.stop();
		// Since the app was started again on the same data folder, stop leaves that folder.
		if (app) await rm(app.dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	it('refuses a path the user never handed over, whether it is there or not', async () => {
		await assert.rejects(addUnhanded([music]), /notHandedOver/);
		await assert.rejects(addUnhanded([path.join(music, 'nowhere')]), /notHandedOver/);

		assert.equal((await page('', 0)).total, 0);
	});

	it('refuses a path that is not there, and adds nothing', async () => {
		await assert.rejects(add([path.join(music, 'nowhere')]), /notFound/);

		assert.equal((await page('', 0)).total, 0);
	});

	it('lists the songs of a folder that is added, in path order, and names the path that is not there', async () => {
		const nowhere = path.join(music, 'nowhere');

		const added = await add([nowhere, music]);

		assert.deepEqual(added, { skipped: [{ path: nowhere, reason: 'notFound' }] });

		await waitForSongs('Help', 'Yesterday');
		await waitForStatus(/^2 songs$/);
		assert.deepEqual(await imports(), []);
	});

	it('adds files at the line above an item', async () => {
		const zebra = path.join(app.dataDir, 'Zebra.wav');
		await writeFile(zebra, silentWav(SONG_SECONDS));
		const { items } = await page('', 0);

		await add([zebra], items[1].entryId);

		await waitForSongs('Help', 'Zebra', 'Yesterday');
	});

	it('takes the keys for the selection after a click on its title bar or an empty part of the list, and not after one on the deck, with nothing moving', async () => {
		const list = await listPlace();
		const emptyPart = { x: list.x + list.width / 2, y: list.y + list.height - 10 };
		const clickTitle = () => app.ui.click(LIBRARY_TITLE);
		const clickEmptyPart = () => app.ui.clickAt(emptyPart);
		const waitForTitles = (...titles: string[]) =>
			waitUntil(`the order ${titles.join(', ')}`, async () => {
				const current = await firstTitles(titles.length);
				return current.every((title, index) => title === titles[index]);
			});
		const before = await places();

		for (const clickPlainPart of [clickTitle, clickEmptyPart]) {
			await app.ui.clickAt(await rowMiddle('Help'));
			await waitForSelected('Help');

			await clickPlainPart();
			await app.ui.press(KEYS.alt, KEYS.down);
			await waitForTitles('Zebra', 'Help', 'Yesterday');
			await waitForSongs('Zebra', 'Help', 'Yesterday');
			await clickPlainPart();
			await app.ui.press(KEYS.alt, KEYS.up);
			await waitForTitles('Help', 'Zebra', 'Yesterday');
			await waitForSongs('Help', 'Zebra', 'Yesterday');

			await clickPlainPart();
			await app.ui.press(KEYS.ctrl, 'a');
			await waitForSelected('Help', 'Zebra', 'Yesterday');

			await app.ui.click(DECK_TITLE);
			await app.ui.press(KEYS.escape);
			await waitForSelected('Help', 'Zebra', 'Yesterday');

			await clickPlainPart();
			await app.ui.press(KEYS.escape);
			await waitForSelected();
			assert.deepEqual(await places(), before);
		}
	});

	it('finds songs while the user types', async () => {
		await app.ui.type(`${LIBRARY} input[type="search"]`, 'yester');

		await waitForSongs('Yesterday');
		await waitForStatus(/^1 song$/);
	});

	it('loads a double-clicked song into the deck, which waits at its start', async () => {
		await doubleClickSong('Yesterday');

		await waitUntil('the song in the deck', async () => (await deckState()).isReady === true);
		assert.equal(await deckTitle(), 'Yesterday');
		assert.equal((await deckState()).isPlaying, false);
	});

	it('closes a message by itself after 8 seconds, with nothing moving', async () => {
		const idle = await places();
		const idleTitle = await titleStart();

		await add([path.join(app.dataDir, 'Zebra.wav')]);

		await waitUntil('the message', async () =>
			(await texts(TOASTS))[0]?.includes('already in the list')
		);
		assert.deepEqual(await places(), idle);
		assert.deepEqual(await titleStart(), idleTitle);
		await waitUntil('the message to close', async () => (await texts(TOASTS)).length === 0, 12_000);
		assert.deepEqual(await places(), idle);
		assert.deepEqual(await titleStart(), idleTitle);
		assert.equal((await page('', 0)).total, 3);
	});

	it('keeps the controls in place when the deck refuses a song and the library says so', async () => {
		await app.ui.click('button[title="Play"]:enabled');
		await waitUntil('the deck to play', async () => (await deckState()).isPlaying === true);
		const before = await places();

		await doubleClickSong('Yesterday');

		await waitUntil('the refusal', async () =>
			(await texts(TOASTS))[0]?.includes('Every deck is playing')
		);
		assert.deepEqual(await places(), before);
		assert.equal((await deckState()).isPlaying, true);

		const dismiss = `${TOASTS} button[aria-label="Dismiss"]`;
		await app.ui.executeScript(
			'document.querySelector(arguments[0]).focus(); return null;',
			dismiss
		);
		await app.ui.type(dismiss, ENTER);
		await waitUntil('the message to go', async () => (await texts(TOASTS)).length === 0);
		assert.deepEqual(await places(), before);
	});

	it('names the first 3 folders under an added folder that cannot be read in one message, counts the rest, and goes on with the songs, with nothing moving', async () => {
		const lockedFolders = ['a', 'b', 'c', 'd', 'e'].map((letter) =>
			path.join(music, `locked-${letter}-${'a-long-name-'.repeat(12)}`)
		);
		for (const locked of lockedFolders) {
			await mkdir(locked);
			await writeFile(path.join(locked, 'Hidden.wav'), silentWav(SHORT_SONG_SECONDS));
			await chmod(locked, 0o000);
		}
		const before = await places();

		try {
			await add([music]);

			const named = lockedFolders.slice(0, 3).join(', ');
			await waitUntil('the folders to be named', async () =>
				(await texts(TOASTS)).some((text) => text.includes(`${named} and 2 more can't be read`))
			);
			await waitUntil('the note about the songs', async () =>
				(await texts(TOASTS)).some((text) => text.includes('already in the list'))
			);
			assert.equal((await texts(TOASTS)).length, 2);
			assert.deepEqual(await places(), before);
		} finally {
			for (const locked of lockedFolders) {
				await chmod(locked, 0o755);
				await rm(locked, { recursive: true });
			}
		}
		assert.equal((await page('', 0)).total, 3);
	});

	it('pages through a long list, drawing only the rows in view', async () => {
		await app.ui.executeScript(
			`const search = document.querySelector(arguments[0] + ' input[type="search"]');
			search.value = ''; search.dispatchEvent(new Event('input', { bubbles: true })); return null;`,
			LIBRARY
		);
		await waitForSongs('Help', 'Zebra', 'Yesterday');
		await add([many]);
		await waitForStatus(/^253 songs$/);

		await scrollListTo(PAGE_SIZE * ROW_HEIGHT);

		await waitUntil('the rows of the second page', async () => {
			const rows = await texts(SONGS);
			return rows.some((row) => row.startsWith(`file-${String(PAGE_SIZE - 3).padStart(4, '0')}`));
		});
		assert.ok((await texts(SONGS)).length <= 20, 'only the rows in view are in the page');

		await scrollListTo(1_000_000);

		await waitUntil('the last row', async () => {
			const rows = await texts(SONGS);
			return rows.at(-1)?.startsWith(`file-${String(PAGE_SIZE + 49).padStart(4, '0')}`);
		});
		assert.deepEqual(await imports(), []);
	});

	it('shows how far an add is and keeps everything in place, until "Stop" ends it', async () => {
		await scrollListTo(0);
		await waitForFirstSongs('Help', 'Zebra', 'Yesterday', 'file-0000', 'file-0001');
		const idle = await places();

		await add([bulk]);
		await app.inspect.call('stall_db_writer', { ms: STALL_MS });

		await waitUntil(
			'the progress',
			async () => /^Adding [\d,]+ of 1,000$/.test((await texts(STATUS_TEXT))[0] ?? ''),
			SHELL_TIMEOUT_MS
		);
		assert.deepEqual(await places(), idle);

		await app.ui.click(`${STATUS} button`);

		await waitUntil('the add to end', async () => (await imports()).length === 0, STALL_MS * 3);
		await waitUntil('the status without progress', async () => {
			const [status] = await texts(STATUS_TEXT);
			return /^\d[\d,]* songs$/.test(status ?? '');
		});
		const { total } = await page('', 0);
		assert.ok(total >= 253 && total < 253 + 1_000, `${total} songs: the add stopped part way`);
		assert.deepEqual(await places(), idle);
	});

	it('keeps the search, the buttons and the status row in view in a small window, and the list takes what is left', async () => {
		await saveLayout({ ...moduleWindow('library', 20, 1), width: 240, height: 224 });
		await reloadPage();
		await waitUntil('the library', async () => (await texts(SONGS)).length > 0, SHELL_TIMEOUT_MS);

		const { window, parts } = await app.ui.executeScript<{
			window: Place;
			parts: Record<string, Place>;
		}>(
			`const place = (element) => {
				const { x, y, width, height } = element.getBoundingClientRect();
				return { x, y, width, height };
			};
			const library = document.querySelector(arguments[0]);
			const part = (selector) => place(library.querySelector(selector));
			return {
				window: place(library),
				parts: {
					search: part('input[type="search"]'),
					addFiles: part('button[title="Add files"]'),
					addFolder: part('button[title="Add a folder"]'),
					scope: part('select'),
					tree: part('nav[aria-label="Folders"]'),
					newFolder: part('nav[aria-label="Folders"] > button'),
					list: part('[data-library-list]'),
					status: part('[data-library-status]')
				}
			};`,
			LIBRARY
		);

		for (const [name, place] of Object.entries(parts)) {
			assert.ok(place.y >= window.y, `${name} starts above the window`);
			assert.ok(
				place.y + place.height <= window.y + window.height,
				`${name} ends below the window`
			);
			assert.ok(
				place.x + place.width <= window.x + window.width,
				`${name} is wider than the window`
			);
		}
	});

	it('selects songs with Ctrl and Shift, and with "Select all", and says how many', async () => {
		await saveLayout(
			{ ...moduleWindow('library', 20, 1), height: 520 },
			moduleWindow('deck', 420, 2)
		);
		await reloadPage();
		await waitForFirstSongs('Help', 'Zebra', 'Yesterday', 'file-0000', 'file-0001');

		await app.ui.clickAt(await rowMiddle('Zebra'));
		await app.ui.clickAt(await rowMiddle('file-0000'), { modifiers: ['ctrl'] });
		await waitForSelected('Zebra', 'file-0000');
		await waitForStatus(/^2 selected · [\d,]+ songs$/);

		await app.ui.clickAt(await rowMiddle('file-0002'), { modifiers: ['shift'] });
		await waitForSelected('file-0000', 'file-0001', 'file-0002');

		await app.ui.click(`${LIBRARY} button[title="Menu"]`);
		await clickText('[role="menuitem"]', 'Select all');
		await waitUntil('every song to be selected', async () => {
			const [, selected, total] =
				/^([\d,]+) selected · ([\d,]+) songs$/.exec((await texts(STATUS_TEXT))[0] ?? '') ?? [];
			return selected !== undefined && selected === total;
		});

		await app.ui.clickAt(await rowMiddle('Help'));
		await waitForSelected('Help');
	});

	it('makes the selection quieter when the user clicks outside the library, and brings it back, with nothing moving', async () => {
		await app.ui.clickAt(await rowMiddle('Help'));
		await waitForSelected('Help');
		await app.ui.click(LIBRARY_TITLE);
		const inFocus = await selectedRing();
		const before = await places();

		await app.ui.click(DECK_TITLE);
		await waitForOtherRing(inFocus);
		await waitForSelected('Help');
		await waitForStatus(/^1 selected · /);
		assert.deepEqual(await places(), before);

		await app.ui.click(LIBRARY_TITLE);
		await waitForRing(inFocus);

		await app.ui.click('[role="menubar"]');
		await waitForOtherRing(inFocus);

		await app.ui.click(`${LIBRARY} button[title="Menu"]`);
		await waitUntil('the menu', async () => (await texts(MENU_ITEMS)).length > 0);
		await waitForRing(inFocus);

		await app.ui.click(DECK_TITLE);
		await waitUntil('the menu to close', async () => (await texts('[role="menu"]')).length === 0);
		await waitForOtherRing(inFocus);
		assert.deepEqual(await places(), before);
	});

	it('opens the menu with its button, and nothing moves when it opens and closes', async () => {
		const before = await places();

		await app.ui.click(`${LIBRARY} button[title="Menu"]`);

		await waitUntil('the menu', async () => (await texts(MENU_ITEMS)).length > 0);
		assert.deepEqual(await texts(MENU_ITEMS), ['Select all', 'Sort all']);
		assert.deepEqual(await places(), before);

		await app.ui.click(`${LIBRARY} button[title="Menu"]`);

		await waitUntil('the menu to close', async () => (await texts('[role="menu"]')).length === 0);
		assert.deepEqual(await places(), before);

		await app.ui.click(`${LIBRARY} button[title="Menu"]`);
		await waitUntil('the menu again', async () => (await texts(MENU_ITEMS)).length > 0);
		await app.ui.press(KEYS.escape);
		await waitUntil(
			'Escape to close the menu',
			async () => (await texts('[role="menu"]')).length === 0
		);
		assert.equal((await texts(SELECTED)).length, 1, 'Escape closes the menu and nothing more');
	});

	it('moves a song by dragging it to a line, and shows the line while it drags', async () => {
		const before = await places();
		const from = await rowMiddle('Help');
		const below = await rowMiddle('file-0001');
		const to = { x: below.x, y: below.y + ROW_HEIGHT / 2 };

		await dragAndHold(from, to, async () => {
			const line = await waitUntil('the line', lineAt);
			assert.ok(Math.abs(line.y - to.y) <= 3, `the line is at ${line.y}, not at ${to.y}`);
			assert.equal(line.top, `${5 * ROW_HEIGHT}px`);
			const during = await places();
			assert.deepEqual(during.search, before.search);
			assert.deepEqual(during.menu, before.menu);
			assert.deepEqual(during.firstRow, before.firstRow);
			assert.deepEqual(during.status, before.status);
		});

		const moved = ['Zebra', 'Yesterday', 'file-0000', 'file-0001', 'Help', 'file-0002'];
		await waitForFirstSongs(...moved);
		assert.deepEqual(await firstTitles(6), moved);
		assert.equal(await lineAt(), null);
	});

	it('moves the selected songs together when one of them is dragged, keeping their order', async () => {
		await app.ui.clickAt(await rowMiddle('Zebra'));
		await app.ui.clickAt(await rowMiddle('file-0000'), { modifiers: ['ctrl'] });
		await waitForSelected('Zebra', 'file-0000');
		const below = await rowMiddle('Help');

		const drop = await dragTo(await rowMiddle('file-0000'), {
			x: below.x,
			y: below.y + ROW_HEIGHT / 2
		});
		await drop();

		const moved = ['Yesterday', 'file-0001', 'Help', 'Zebra', 'file-0000', 'file-0002'];
		await waitForFirstSongs(...moved);
		assert.deepEqual(await firstTitles(6), moved);
		await waitForSelected('Zebra', 'file-0000');
	});

	it('keeps the order when the app is started again', async () => {
		const order = await firstTitles(8);
		const { total } = await page('', 0);

		await app.stop({ keepData: true });
		app = await startApp({ environment: ENVIRONMENT, dataDir: app.dataDir });
		await waitUntil('the list', async () => (await texts(SONGS)).length > 0, SHELL_TIMEOUT_MS);
		await ignoreFocusLossOfTheSystem(app);

		assert.deepEqual(await firstTitles(8), order);
		assert.equal((await page('', 0)).total, total);
		await waitForFirstSongs(...order.slice(0, 6));
	});

	it('scrolls the list while a song is dragged at its edge, and the line follows, also when the window draws late', async () => {
		const list = await listPlace();
		assert.equal(list.scrollTop, 0);
		const first = (await firstTitles(1))[0];
		const to = { x: list.x + list.width / 2, y: list.y + list.height - 6 };
		/** The line between the two rows nearest the pointer is at most half a row from it. */
		const assertAtPointer = (line: { y: number } | null, when: string) =>
			assert.ok(
				line && Math.abs(line.y - to.y) <= ROW_HEIGHT / 2 + 1,
				`${when}, the line is at ${line?.y}, not at ${to.y}`
			);

		await dragAndHold(await rowMiddle(first), to, async () => {
			const firstLine = await waitUntil('the line at the bottom', async () => {
				const line = await lineAt();
				return line && (await listPlace()).scrollTop > 0 ? line : null;
			});
			assertAtPointer(firstLine, 'when the list scrolls');
			// The list goes on scrolling while the main thread holds up the next frame.
			await app.inspect.call('stall_main_thread', { ms: LATE_FRAME_MS });
			assertAtPointer(await lineAt(), 'after a late frame');
			const scrolled = (await listPlace()).scrollTop;
			await waitUntil(
				'the line to move on with the list',
				async () =>
					Number.parseFloat((await lineAt())?.top ?? '0') > Number.parseFloat(firstLine.top)
			);
			await waitUntil(
				'the list to scroll on',
				async () => (await listPlace()).scrollTop > scrolled
			);
		});

		await waitUntil('the song to be moved down', async () => (await firstTitles(1))[0] !== first);
		await scrollListTo(0);
	});

	it('sorts the whole list from the menu, and Undo puts the old order back, with nothing moving', async () => {
		const order = await firstTitles(8);
		const before = await places();

		await app.ui.click(`${LIBRARY} button[title="Menu"]`);
		await clickText('[role="menuitem"]', 'Sort all');
		await clickText('[role="menuitem"]', 'Length');
		await clickText('[role="menuitem"]', 'Descending');

		await waitUntil('the longest songs first', async () => {
			const titles = await firstTitles(3);
			return ['Help', 'Yesterday', 'Zebra'].every((title) => titles.includes(title));
		});
		await waitUntil('the Undo button', async () => (await texts(`${STATUS} button`))[0] === 'Undo');
		assert.deepEqual(await places(), before);

		await app.ui.click(`${STATUS} button`);

		await waitUntil('the old order', async () => {
			const titles = await firstTitles(8);
			return titles.every((title, index) => title === order[index]);
		});
		await waitUntil('Undo to go', async () => (await texts(`${STATUS} button`)).length === 0);
		assert.deepEqual(await places(), before);
	});

	it('shuffles the whole list from the menu, and Undo puts the old order back, with nothing moving', async () => {
		await scrollListTo(0);
		const order = await firstTitles(8);
		const before = await places();

		await app.ui.click(`${LIBRARY} button[title="Menu"]`);
		await clickText('[role="menuitem"]', 'Sort all');
		await clickText('[role="menuitem"]', 'Shuffle');

		await waitUntil('another order', async () =>
			(await firstTitles(8)).some((title, index) => title !== order[index])
		);
		await waitUntil('the Undo button', async () => (await texts(`${STATUS} button`))[0] === 'Undo');
		assert.deepEqual(await places(), before);

		await app.ui.click(`${STATUS} button`);

		await waitUntil('the old order', async () => {
			const titles = await firstTitles(8);
			return titles.every((title, index) => title === order[index]);
		});
		await waitUntil('Undo to go', async () => (await texts(`${STATUS} button`)).length === 0);
		assert.deepEqual(await places(), before);
	});

	it('keeps the size of its window when the pointer moves during a press on a menu that sticks out of it', async () => {
		const before = await places();
		await app.ui.click(`${LIBRARY} button[title="Menu"]`);
		const item = await waitUntil('the menu', () => middleOfText('[role="menuitem"]', 'Sort all'));
		assert.ok(item.x > before.list.x + before.list.width, 'the item is over the window');

		await app.ui.drag(item, { x: item.x + 40, y: item.y });

		await waitUntil('the submenu', () => middleOfText('[role="menuitem"]', 'Shuffle'));
		await app.ui.press(ESCAPE);
		await app.ui.press(ESCAPE);
		await waitUntil('the menu to close', async () => (await texts(MENU_ITEMS)).length === 0);
		assert.deepEqual(await places(), before);
	});

	it('keeps a shuffled order when the app is started again', async () => {
		await scrollListTo(0);
		const { total } = await page('', 0);
		const order = await firstTitles(8);
		const entryIds = await app.inspect.call<number[]>('rpc', {
			command: 'library_entry_ids',
			args: { folderId: ALL_MEDIA, text: '', offset: 0, count: total }
		});
		await app.ui.click(`${LIBRARY} button[title="Menu"]`);
		await clickText('[role="menuitem"]', 'Sort all');
		await clickText('[role="menuitem"]', 'Shuffle');
		await waitUntil('the Undo button', async () => (await texts(`${STATUS} button`))[0] === 'Undo');
		const shuffled = await firstTitles(8);

		await app.stop({ keepData: true });
		app = await startApp({ environment: ENVIRONMENT, dataDir: app.dataDir });
		await waitUntil('the list', async () => (await texts(SONGS)).length > 0, SHELL_TIMEOUT_MS);
		await ignoreFocusLossOfTheSystem(app);

		assert.deepEqual(await firstTitles(8), shuffled);
		await waitForFirstSongs(...shuffled.slice(0, 6));
		for (const entryId of entryIds) {
			await app.inspect.call('rpc', {
				command: 'library_move',
				args: { fromFolderId: ALL_MEDIA, entryIds: [entryId], toFolderId: ALL_MEDIA, line: null }
			});
		}
		await waitUntil('the order from before the shuffle', async () =>
			(await firstTitles(8)).every((title, index) => title === order[index])
		);
	});

	it('moves the selected song one place with Alt+Down and Alt+Up, and it stays selected', async () => {
		await scrollListTo(0);
		const order = await firstTitles(8);
		await app.ui.clickAt(await rowMiddle(order[2]));
		await waitForSelected(order[2]);

		await app.ui.press(KEYS.alt, KEYS.down);

		const down = [order[0], order[1], order[3], order[2], ...order.slice(4)];
		await waitUntil('the song one place down', async () =>
			(await firstTitles(8)).every((title, index) => title === down[index])
		);
		await waitForSelected(order[2]);

		await app.ui.press(KEYS.alt, KEYS.up);

		await waitUntil('the song back', async () =>
			(await firstTitles(8)).every((title, index) => title === order[index])
		);
		await waitForSelected(order[2]);
	});

	it('moves songs that are apart each one place with Alt+Down, and keeps the gap between them', async () => {
		await scrollListTo(0);
		const order = await firstTitles(8);
		await app.ui.clickAt(await rowMiddle(order[1]));
		await app.ui.clickAt(await rowMiddle(order[4]), { modifiers: ['ctrl'] });
		await waitForSelected(order[1], order[4]);

		await app.ui.press(KEYS.alt, KEYS.down);

		const down = [order[0], order[2], order[1], order[3], order[5], order[4], ...order.slice(6)];
		await waitUntil('both songs one place down', async () =>
			(await firstTitles(8)).every((title, index) => title === down[index])
		);
		await waitForSelected(order[1], order[4]);

		await app.ui.press(KEYS.alt, KEYS.up);

		await waitUntil('both songs back', async () =>
			(await firstTitles(8)).every((title, index) => title === order[index])
		);
	});

	it('moves the song one place for each of two presses of Alt+Down that come while the DB writer is stalled, and a held key adds nothing', async () => {
		await scrollListTo(0);
		const order = await firstTitles(8);
		await app.ui.clickAt(await rowMiddle(order[2]));
		await waitForSelected(order[2]);
		const twoDown = [order[0], order[1], order[3], order[4], order[2], ...order.slice(5)];
		const holdDown = () =>
			app.ui.executeScript(
				`document.activeElement.dispatchEvent(new KeyboardEvent('keydown', {
					key: 'ArrowDown', altKey: true, repeat: true, bubbles: true, cancelable: true
				}));`
			);

		await app.inspect.call('stall_db_writer', { ms: STALL_MS });
		await app.ui.press(KEYS.alt, KEYS.down);
		await app.ui.press(KEYS.alt, KEYS.down);
		for (let repeat = 0; repeat < 3; repeat++) await holdDown();

		await waitUntil(
			'the song two places down',
			async () => (await firstTitles(8)).every((title, index) => title === twoDown[index]),
			STALL_MS * 3
		);
		await sleep(500);
		assert.deepEqual(await firstTitles(8), twoDown);
		await waitForSelected(order[2]);

		await app.ui.press(KEYS.alt, KEYS.up);
		await app.ui.press(KEYS.alt, KEYS.up);

		await waitUntil('the song back', async () =>
			(await firstTitles(8)).every((title, index) => title === order[index])
		);
	});

	it('undoes a sort with Ctrl+Z, but leaves Ctrl+Z to the search box', async () => {
		const order = await firstTitles(8);
		await app.ui.click(`${LIBRARY} button[title="Menu"]`);
		await clickText('[role="menuitem"]', 'Sort all');
		await clickText('[role="menuitem"]', 'Length');
		await clickText('[role="menuitem"]', 'Descending');
		await waitUntil('the Undo button', async () => (await texts(`${STATUS} button`))[0] === 'Undo');

		await app.ui.click(`${LIBRARY} input[type="search"]`);
		await app.ui.press(KEYS.ctrl, 'z');
		await sleep(300);

		assert.deepEqual(await texts(`${STATUS} button`), ['Undo']);

		const [top] = await firstTitles(1);
		await waitForFirstSongs(top);
		await app.ui.clickAt(await rowMiddle(top));
		await app.ui.press(KEYS.ctrl, 'z');

		await waitUntil('the old order', async () =>
			(await firstTitles(8)).every((title, index) => title === order[index])
		);
		await waitUntil('Undo to go', async () => (await texts(`${STATUS} button`)).length === 0);
	});

	it('undoes a sort with Ctrl+Z after a click on the title bar or on the status row, and not after one on the deck', async () => {
		const order = await firstTitles(8);

		for (const plainPart of [LIBRARY_TITLE, STATUS_TEXT]) {
			await app.ui.click(`${LIBRARY} button[title="Menu"]`);
			await clickText('[role="menuitem"]', 'Sort all');
			await clickText('[role="menuitem"]', 'Length');
			await clickText('[role="menuitem"]', 'Descending');
			await waitUntil(
				'the Undo button',
				async () => (await texts(`${STATUS} button`))[0] === 'Undo'
			);

			await app.ui.click(DECK_TITLE);
			await app.ui.press(KEYS.ctrl, 'z');
			await sleep(300);
			assert.deepEqual(await texts(`${STATUS} button`), ['Undo']);

			await app.ui.click(plainPart);
			await app.ui.press(KEYS.ctrl, 'z');

			await waitUntil('the old order', async () =>
				(await firstTitles(8)).every((title, index) => title === order[index])
			);
			await waitUntil('Undo to go', async () => (await texts(`${STATUS} button`)).length === 0);
		}
	});

	it('goes on with the arrow keys from the song last clicked, also when it is no longer selected, after a click on the title bar and not after one on the deck, with nothing moving', async () => {
		await scrollListTo(0);
		const order = await firstTitles(8);
		const before = await places();
		await app.ui.clickAt(await rowMiddle(order[2]));
		await waitForSelected(order[2]);

		await app.ui.click(DECK_TITLE);
		await app.ui.press(KEYS.down);
		await sleep(300);
		await waitForSelected(order[2]);

		await app.ui.click(LIBRARY_TITLE);
		await app.ui.press(KEYS.down);
		await waitForSelected(order[3]);

		await app.ui.click(LIBRARY_TITLE);
		await app.ui.press(KEYS.escape);
		await waitForSelected();
		await app.ui.click(LIBRARY_TITLE);
		await app.ui.press(KEYS.up);
		await waitForSelected(order[2]);

		await app.ui.click(LIBRARY_TITLE);
		await app.ui.press(KEYS.shift, KEYS.down);
		await waitForSelected(order[2], order[3]);
		assert.deepEqual(await places(), before);
	});

	it('starts a Shift-click range at the song that was clicked, also after a sort moved it to the bottom', async () => {
		await scrollListTo(0);
		const order = await firstTitles(8);
		const { total } = await page('', 0);
		const longest = order.find((title) => ['Help', 'Yesterday', 'Zebra'].includes(title))!;
		await app.ui.clickAt(await rowMiddle(longest));
		await waitForSelected(longest);
		await app.ui.click(`${LIBRARY} button[title="Menu"]`);
		await clickText('[role="menuitem"]', 'Sort all');
		await clickText('[role="menuitem"]', 'Length');
		await clickText('[role="menuitem"]', 'Ascending');
		await waitUntil('the Undo button', async () => (await texts(`${STATUS} button`))[0] === 'Undo');
		await waitUntil('the song to leave the top', async () =>
			(await texts(SONGS)).every((row) => !row.startsWith(longest))
		);

		const [top] = await firstTitles(1);
		await waitForFirstSongs(top);
		await app.ui.clickAt(await rowMiddle(top), { modifiers: ['shift'] });

		await waitUntil('the range from the song to the top', async () => {
			const status = (await texts(STATUS_TEXT))[0] ?? '';
			return Number(/^([\d,]+) selected/.exec(status)?.[1].replaceAll(',', '')) >= total - 2;
		});
		await app.ui.click(`${STATUS} button`);
		await waitUntil('the old order', async () =>
			(await firstTitles(8)).every((title, index) => title === order[index])
		);
		await app.ui.press(KEYS.escape);
		await waitForSelected();
	});

	it('leaves the keys alone while songs are dragged, and takes them again after the drop and after Escape', async () => {
		await scrollListTo(0);
		const order = await firstTitles(8);
		const moved = (index: number) => {
			const titles = order.filter((title) => title !== order[2]);
			titles.splice(index, 0, order[2]);
			return titles;
		};
		const waitForOrder = (titles: string[]) =>
			waitUntil(`the order ${titles.join(', ')}`, async () =>
				(await firstTitles(8)).every((title, index) => title === titles[index])
			);
		await app.ui.clickAt(await rowMiddle(order[2]));
		await waitForSelected(order[2]);
		const below = await rowMiddle(order[5]);
		const to = { x: below.x, y: below.y + ROW_HEIGHT / 2 };

		await dragAndHold(await rowMiddle(order[2]), to, async () => {
			await waitUntil('the line', lineAt);
			const { scrollTop } = await listPlace();
			await app.ui.press(KEYS.ctrl, 'a');
			await app.ui.press(KEYS.down);
			await app.ui.press(KEYS.alt, KEYS.up);
			for (const key of [KEYS.home, KEYS.pageUp, KEYS.pageDown, KEYS.end, KEYS.space]) {
				await app.ui.press(key);
			}
			await sleep(300);
			await waitForSelected(order[2]);
			assert.deepEqual(await firstTitles(8), order);
			assert.equal((await listPlace()).scrollTop, scrollTop);
		});

		await waitForOrder(moved(5));
		await waitForSelected(order[2]);
		for (const index of [4, 3, 2]) {
			await app.ui.press(KEYS.alt, KEYS.up);
			await waitForOrder(moved(index));
		}

		await dragAndHold(await rowMiddle(order[2]), to, async () => {
			await waitUntil('the line', lineAt);
			await app.ui.press(KEYS.escape);
			await waitUntil('the line to go', async () => (await lineAt()) === null);
		});
		assert.deepEqual(await firstTitles(8), order);
		await waitForSelected(order[2]);

		const { total } = await page('', 0);
		await app.ui.press(KEYS.ctrl, 'a');
		await waitUntil('all songs to be selected', async () => {
			const status = (await texts(STATUS_TEXT))[0] ?? '';
			return Number(/^([\d,]+) selected/.exec(status)?.[1].replaceAll(',', '')) === total;
		});
		await app.ui.press(KEYS.escape);
		await waitForSelected();
	});

	it('opens the menu of a song with a right click, which asks before it removes the song from the library, and keeps the file on disk', async () => {
		const zebra = path.join(app.dataDir, 'Zebra.wav');
		const { total } = await page('', 0);
		const before = await places();
		await app.ui.clickAt(await rowMiddle('Zebra'));
		await waitForSelected('Zebra');
		await app.ui.click(LIBRARY_TITLE);
		const inFocus = await selectedRing();

		await app.ui.clickAt(await rowMiddle('Zebra'), { button: 2 });
		await waitUntil('the menu of the song', async () => (await texts(MENU_ITEMS)).length > 0);
		assert.deepEqual(await texts(MENU_ITEMS), [
			'Copy',
			'Add to folder',
			'Remove from the library',
			'Delete from device',
			'Select all',
			'Sort all'
		]);
		assert.equal(await selectedRing(), inFocus);
		await clickText('[role="menuitem"]', 'Remove from the library');
		await waitUntil('the question', async () => (await texts('[role="dialog"]')).length > 0);
		assert.match((await texts('[role="dialog"]'))[0], /The files stay on your disk\./);
		await waitForOtherRing(inFocus);
		await clickText('[role="dialog"] button', 'Cancel');

		await waitUntil(
			'the question to go',
			async () => (await texts('[role="dialog"]')).length === 0
		);
		await waitForRing(inFocus);
		assert.equal((await page('', 0)).total, total);
		assert.deepEqual(await places(), before);

		await app.ui.clickAt(await rowMiddle('Zebra'), { button: 2 });
		await clickText('[role="menuitem"]', 'Remove from the library');
		await clickText('[role="dialog"] button', 'Remove from the library');

		await waitUntil('the song to be gone', async () => (await page('', 0)).total === total - 1);
		await waitUntil('the row to be gone', async () =>
			(await texts(SONGS)).every((row) => !row.startsWith('Zebra'))
		);
		assert.ok((await stat(zebra)).isFile(), 'the file is still on disk');
		assert.deepEqual((await places()).search, before.search);
		assert.deepEqual((await places()).menu, before.menu);
	});

	// After a right click the WebDriver sends no pointer events for the left button, so this stays
	// behind the tests that click the title bars.
	it('copies the text of a song from its menu, to paste in the search box, and of two selected songs', async () => {
		await scrollListTo(0);
		const [first, second] = await firstTitles(2);
		const tagged = path.join(app.dataDir, 'Tagged.wav');
		await writeFile(tagged, taggedSilentWav(SONG_SECONDS, 'Bohemian', 'Queen'));
		const { items } = await page('', 0);
		await add([tagged], items[0].entryId);
		await waitForFirstSongs('Bohemian');
		const before = await places();
		const search = `${LIBRARY} input[type="search"]`;
		const emptySearch = () =>
			app.ui.executeScript(
				`const search = document.querySelector(arguments[0]);
				search.value = '';
				search.dispatchEvent(new Event('input', { bubbles: true }));
				search.focus();
				if (!window.listensToPaste) {
					window.listensToPaste = true;
					document.addEventListener('paste', (event) => {
						window.pastedText = event.clipboardData.getData('text/plain');
					}, true);
				}
				window.pastedText = null;
				return null;`,
				search
			);
		/** Pastes into the search box until the clipboard holds what the copy put on it, then empties the box. */
		const pastes = async (expected: string) => {
			await waitUntil(`the clipboard to hold ${JSON.stringify(expected)}`, async () => {
				await emptySearch();
				await app.ui.press(KEYS.ctrl, 'v');
				const got = await app.ui.executeScript<string | null>('return window.pastedText;');
				return got === expected;
			});
			await emptySearch();
			await waitForFirstSongs('Bohemian', first, second);
		};
		const copy = async (rowTitle: string, choice: string) => {
			await app.ui.clickAt(await rowMiddle(rowTitle), { button: 2 });
			await clickText('[role="menuitem"]', 'Copy');
			await clickText('[role="menuitem"]', choice);
			await waitUntil('the menu to close', async () => (await texts(MENU_ITEMS)).length === 0);
		};

		await copy('Bohemian', 'Title');
		await pastes('Bohemian');
		await copy('Bohemian', 'Artist');
		await pastes('Queen');
		await copy('Bohemian', 'Artist - Title');
		await pastes('Queen - Bohemian');
		await copy('Bohemian', 'File location');
		await pastes(tagged);
		await copy(first, 'Artist - Title');
		await pastes(first);

		const artistIsOff = async (rowTitle: string) => {
			await app.ui.clickAt(await rowMiddle(rowTitle), { button: 2 });
			await clickText('[role="menuitem"]', 'Copy');
			const disabled = await app.ui.executeScript<boolean>(
				`return [...document.querySelectorAll('[role="menu"] [role="menuitem"]')].find(
					(item) => item.textContent.trim() === 'Artist'
				).disabled;`
			);
			await app.ui.press(ESCAPE);
			await app.ui.press(ESCAPE);
			await waitUntil('the menu to close', async () => (await texts(MENU_ITEMS)).length === 0);
			return disabled;
		};
		assert.equal(await artistIsOff('Bohemian'), false);
		assert.equal(await artistIsOff(first), true);

		await app.ui.clickAt(await rowMiddle(first));
		await app.ui.clickAt(await rowMiddle(second), { modifiers: ['ctrl'] });
		await waitForSelected(first, second);
		// The WebDriver's right click ends in a click, which would select only the song.
		await app.ui.press(KEYS.shift, KEYS.f10);
		await clickText('[role="menuitem"]', 'Copy');
		await clickText('[role="menuitem"]', 'Title');
		await pastes(`${first}\n${second}`);

		await app.inspect.call('rpc', {
			command: 'library_remove',
			args: { folderId: ALL_MEDIA, entryIds: [(await page('', 0)).items[0].entryId] }
		});
		await waitForFirstSongs(first);
		await app.ui.executeScript(
			`const search = document.querySelector(arguments[0]);
			search.value = '';
			search.dispatchEvent(new Event('input', { bubbles: true }));
			search.blur();
			return null;`,
			search
		);
		assert.deepEqual((await places()).search, before.search);
		assert.deepEqual((await places()).menu, before.menu);
	});

	describe('missing files', () => {
		const MISSING = "This file can't be found or read.";
		let away: string;
		let moved: string;

		/** Whether each row of a song from the folder that moves shows the error icon, from the top. */
		const awayRows = () =>
			app.ui.executeScript<{ missing: boolean; y: number; height: number }[]>(
				`return [...document.querySelectorAll(arguments[0])]
					.filter((row) => row.textContent.trim().startsWith('Away'))
					.map((row) => {
						const { y, height } = row.getBoundingClientRect();
						const icon = row.querySelector('[role="img"]');
						return { missing: icon?.getAttribute('aria-label') === arguments[1], y, height };
					});`,
				SONGS,
				MISSING
			);

		const waitForAwayRows = (missing: boolean) =>
			waitUntil(
				`the songs that moved to be ${missing ? 'grey' : 'normal'}`,
				async () => {
					const rows = await awayRows();
					return rows.length === 3 && rows.every((row) => row.missing === missing) && rows;
				},
				15_000
			);

		/** Scrolls to other songs and back, as the user does to look at the songs again. */
		const scrollAwayAndBack = async () => {
			await scrollListTo(PAGE_SIZE * ROW_HEIGHT);
			await waitUntil('other songs in view', async () => (await awayRows()).length === 0);
			await sleep(500);
			await scrollListTo(0);
		};

		before(async () => {
			away = path.join(app.dataDir, 'away');
			moved = path.join(app.dataDir, 'moved');
			await mkdir(away);
			for (const name of ['Away 1', 'Away 2', 'Away 3']) {
				await writeFile(path.join(away, `${name}.wav`), silentWav(SHORT_SONG_SECONDS));
			}
			await scrollListTo(0);
			const { items } = await page('', 0);
			await add([away], items[0].entryId);
			await waitForAwayRows(false);
		});

		it('turns the songs of a folder that moved grey with the error icon once they are in view again, with nothing moving', async () => {
			const before = await places();
			const rowsBefore = await awayRows();

			await rename(away, moved);
			await scrollAwayAndBack();

			const grey = await waitForAwayRows(true);
			assert.deepEqual(
				grey.map(({ y, height }) => ({ y, height })),
				rowsBefore.map(({ y, height }) => ({ y, height }))
			);
			assert.deepEqual(await places(), before);
			const titles = await app.ui.executeScript<string[]>(
				`return [...document.querySelectorAll(arguments[0] + ' [role="img"][aria-label="' + arguments[1] + '"]')]
					.map((icon) => icon.title);`,
				SONGS,
				MISSING
			);
			assert.deepEqual(titles, [MISSING, MISSING, MISSING]);
		});

		it('offers "Locate file" for a grey song, and locating one fixes the others of its folder, with nothing moving', async () => {
			const before = await places();
			const rowsBefore = await awayRows();

			await app.ui.clickAt(await rowMiddle('Away 2'), { button: 2 });
			await waitUntil(
				'the menu of the song',
				async () => (await texts(MENU_ITEMS))[0] === 'Locate file'
			);
			await app.ui.press(ESCAPE);
			await waitUntil('the menu to close', async () => (await texts(MENU_ITEMS)).length === 0);
			// The menu item opens the system's file picker, which WebDriver can't reach, so the
			// file comes as a drop.
			const entryId = (await page('', 0)).items.find((item) =>
				item.title.startsWith('Away 2')
			)!.entryId;
			const located = path.join(moved, 'Away 2.wav');
			await app.inspect.call('drop_files', { paths: [located] });
			const fixed = await app.inspect.call('rpc', {
				command: 'library_locate',
				args: { folderId: ALL_MEDIA, entryId, path: located }
			});

			assert.equal(fixed, 3);
			const normal = await waitForAwayRows(false);
			assert.deepEqual(
				normal.map(({ y, height }) => ({ y, height })),
				rowsBefore.map(({ y, height }) => ({ y, height }))
			);
			assert.deepEqual(await places(), before);
			const paths = (await page('', 0)).items
				.filter((item) => item.title.startsWith('Away'))
				.map((item) => item.path);
			assert.deepEqual(
				paths,
				['Away 1', 'Away 2', 'Away 3'].map((name) => path.join(moved, `${name}.wav`))
			);
		});
	});

	describe('folders', () => {
		const LIBRARY_B = '[data-window-id="library-b"]';
		const SONGS_B = `${LIBRARY_B} ul[aria-label="Songs"] li`;
		const DIALOG = '[role="dialog"]';
		const tree = (libraryWindow: string) => `${libraryWindow} nav[aria-label="Folders"]`;

		const libraryFolders = async () => {
			const { folders } = await storeState('library', 'streamline:library@1');
			return Array.isArray(folders) ? folders : [];
		};

		/** The id of the folder at this path of names, as the host has it. */
		const folderId = async (...names: string[]) => {
			let level: unknown[] = await libraryFolders();
			let found: unknown;
			for (const name of names) {
				found = level.find((folder) => isRecord(folder) && folder.name === name);
				level = isRecord(found) && Array.isArray(found.children) ? found.children : [];
			}
			assert.ok(isRecord(found) && typeof found.id === 'string', `no folder ${names.join(' / ')}`);
			return found.id as string;
		};

		const songsOf = async (folder: string) =>
			(
				await app.inspect.call<Page>('rpc', {
					command: 'library_page',
					args: { folderId: folder, text: '', offset: 0 }
				})
			).items.map((item) => item.title);

		const entryIdOf = async (title: string) => {
			const found = (await page(title, 0)).items.find((item) => item.title === title);
			assert.ok(found, `no song ${title}`);
			return found.entryId;
		};

		const addTo = async (folder: string, ...titles: string[]) =>
			app.inspect.call('rpc', {
				command: 'library_add_to',
				args: {
					fromFolderId: ALL_MEDIA,
					entryIds: await Promise.all(titles.map(entryIdOf)),
					toFolderId: folder,
					line: null
				}
			});

		const treeNames = (libraryWindow: string) => texts(`${tree(libraryWindow)} li`);
		const openFolderName = (libraryWindow: string) =>
			app.ui.executeScript<string | null>(
				`return document.querySelector(arguments[0])?.textContent.trim() ?? null;`,
				`${tree(libraryWindow)} [aria-current="true"]`
			);
		const waitForTree = (libraryWindow: string, ...names: string[]) =>
			waitUntil(`the folders ${names.join(', ')} in ${libraryWindow}`, async () => {
				const shown = await treeNames(libraryWindow);
				return shown.length === names.length && shown.every((name, i) => name === names[i]);
			});
		const waitForRows = (rows: string, ...titles: string[]) =>
			waitUntil(`the songs ${titles.join(', ')} in ${rows}`, async () => {
				const shown = await texts(rows);
				return shown.length === titles.length && shown.every((row, i) => row.startsWith(titles[i]));
			});

		const openFolder = async (libraryWindow: string, name: string) => {
			await clickText(`${tree(libraryWindow)} button`, name);
			await waitUntil(
				`${name} to open`,
				async () => (await openFolderName(libraryWindow)) === name
			);
		};

		/** The middle of the row of the song with this title, and its top, in viewport pixels. */
		const rowIn = (rows: string, title: string) =>
			waitUntil(`the row of ${title}`, () =>
				app.ui.executeScript<{ x: number; y: number; top: number } | null>(
					`const row = [...document.querySelectorAll(arguments[0])]
						.find((element) => element.textContent.trim().startsWith(arguments[1]));
					if (!row) return null;
					const { x, y, width, height } = row.getBoundingClientRect();
					return { x: x + width / 2, y: y + height / 2, top: y };`,
					rows,
					title
				)
			);

		/**
		 * A right click by an event the page dispatches. WebKitGTK's driver never lets go of its right
		 * button, so a right click through it would end the pointer drags of the later tests.
		 */
		const rightClick = async (selector: string, text: string) => {
			const clicked = await waitUntil(`${text} in ${selector}`, () =>
				app.ui.executeScript<boolean>(
					`const found = [...document.querySelectorAll(arguments[0])]
						.find((element) => element.textContent.trim().startsWith(arguments[1]));
					if (!found) return false;
					const { x, y, width, height } = found.getBoundingClientRect();
					found.dispatchEvent(new MouseEvent('contextmenu', {
						bubbles: true, cancelable: true, view: window, button: 2,
						clientX: x + width / 2, clientY: y + height / 2
					}));
					return true;`,
					selector,
					text
				)
			);
			assert.ok(clicked);
		};

		const folderMenu = async (libraryWindow: string, name: string, ...items: string[]) => {
			await rightClick(`${tree(libraryWindow)} [data-folder-row]`, name);
			for (const item of items) await clickText('[role="menuitem"]', item);
		};

		const songMenu = async (rows: string, title: string, ...items: string[]) => {
			await rightClick(`${rows} button`, title);
			for (const item of items) await clickText('[role="menuitem"]', item);
		};

		/** Sets the name in the box through the page: WebKitGTK's driver types capitals in lower case. */
		const typeName = async (name: string) => {
			const input = `${DIALOG} input[type="text"]`;
			await waitUntil('the name box', async () => (await texts(input)).length > 0);
			await app.ui.executeScript(
				`const input = document.querySelector(arguments[0]);
				input.value = arguments[1];
				input.dispatchEvent(new Event('input', { bubbles: true }));
				return null;`,
				input,
				name
			);
		};

		const answer = (label: string) => clickText(`${DIALOG} button`, label);
		const dialogText = async () => (await texts(DIALOG))[0] ?? '';
		const waitForNoDialog = () =>
			waitUntil('the dialog to close', async () => (await texts(DIALOG)).length === 0);

		const createFolder = async (name: string) => {
			await typeName(name);
			await answer('Create');
			await waitForNoDialog();
		};

		/** Where the name box and the buttons of the dialog are: the error under the name must not move them. */
		const dialogPlaces = async () => {
			await dialogsArePlaced(app.ui);
			return app.ui.executeScript<Record<string, Place>>(
				`const place = (element) => {
					const { x, y, width, height } = element.getBoundingClientRect();
					return { x, y, width, height };
				};
				const dialog = document.querySelector(arguments[0]);
				const button = (text) =>
					[...dialog.querySelectorAll('button')].find((element) => element.textContent.trim() === text);
				return {
					dialog: place(dialog),
					name: place(dialog.querySelector('input')),
					cancel: place(button('Cancel')),
					create: place(button('Create'))
				};`,
				DIALOG
			);
		};

		const isHighlighted = (libraryWindow: string, name: string) =>
			app.ui.executeScript<boolean>(
				`const row = [...document.querySelectorAll(arguments[0])]
					.find((element) => element.textContent.trim() === arguments[1]);
				return row?.closest('li')?.hasAttribute('data-highlighted') ?? false;`,
				`${tree(libraryWindow)} button`,
				name
			);

		/** Unfolds or folds a folder with its chevron, once the middle of that is in view. */
		const toggleFolder = async (name: string, action: 'Show' | 'Hide') => {
			const label = `${action} the subfolders of ${name}`;
			const middle = await waitUntil(`the button "${label}"`, () =>
				app.ui.executeScript<{ x: number; y: number } | null>(
					`const button = document.querySelector(arguments[0]);
					if (!button) return null;
					const { x, y, width, height } = button.getBoundingClientRect();
					const middle = { x: x + width / 2, y: y + height / 2 };
					return button.contains(document.elementFromPoint(middle.x, middle.y)) ? middle : null;`,
					`${tree(LIBRARY)} button[aria-label="${label}"]`
				)
			);
			await app.ui.clickAt(middle);
		};

		const treeButton = (libraryWindow: string, name: string) =>
			waitUntil(`${name} in the tree`, () => middleOfText(`${tree(libraryWindow)} button`, name));

		/** The app writes the layout half a second after its last change, and the test kills the app. */
		const LAYOUT_SAVED_MS = 1_500;

		const restart = async () => {
			await sleep(LAYOUT_SAVED_MS);
			await app.stop({ keepData: true });
			app = await startApp({ environment: ENVIRONMENT, dataDir: app.dataDir });
			await waitUntil(
				'both windows',
				async () =>
					(await treeNames(LIBRARY_B)).length > 0 && (await treeNames(LIBRARY)).length > 0,
				SHELL_TIMEOUT_MS
			);
			await ignoreFocusLossOfTheSystem(app);
		};

		before(async () => {
			await saveLayout(
				{ ...moduleWindow('library', 20, 1), width: 600, height: 560 },
				{
					...moduleWindow('library', 640, 2),
					id: 'library-b',
					title: 'library b',
					width: 600,
					height: 560
				}
			);
			await reloadPage();
			await waitForTree(LIBRARY, 'All media');
			await waitForTree(LIBRARY_B, 'All media');
		});

		it('creates, renames, moves, merges and deletes folders, and the other window follows', async () => {
			await clickText(`${tree(LIBRARY)} button`, 'New folder');
			await createFolder('Show');
			await clickText(`${tree(LIBRARY)} button`, 'New folder');
			await createFolder('Pop');
			await waitForTree(LIBRARY, 'All media', 'Show', 'Pop');
			await waitForTree(LIBRARY_B, 'All media', 'Show', 'Pop');

			await clickText(`${tree(LIBRARY)} button`, 'New folder');
			await typeName('show');
			const beforeError = await dialogPlaces();
			await answer('Create');
			await waitUntil('the error', async () =>
				(await dialogText()).includes('A folder named "Show" is already there.')
			);
			assert.deepEqual(await dialogPlaces(), beforeError);
			// The numbered name keeps the spelling the user typed.
			await answer('Use "show (1)"');
			await waitForNoDialog();

			await folderMenu(LIBRARY, 'Pop', 'New folder');
			await createFolder('Jingles');
			await waitForTree(LIBRARY, 'All media', 'Show', 'Pop', 'Jingles', 'show (1)');
			await waitForTree(LIBRARY_B, 'All media', 'Show', 'Pop', 'show (1)');

			await folderMenu(LIBRARY, 'show (1)', 'Rename');
			await typeName('Rock');
			await answer('Rename');
			await waitForTree(LIBRARY, 'All media', 'Show', 'Pop', 'Jingles', 'Rock');

			await folderMenu(LIBRARY, 'Rock', 'Move to', 'Show');
			await waitForTree(LIBRARY, 'All media', 'Show', 'Rock', 'Pop', 'Jingles');

			await folderMenu(LIBRARY, 'Pop', 'Rename');
			await typeName('Show');
			await answer('Rename');
			await waitUntil('the question', async () =>
				(await dialogText()).includes('A folder named "Show" is already there.')
			);
			assert.match(await dialogText(), /Merging can't be undone\./);
			await answer('Merge');
			await waitForNoDialog();
			await waitForTree(LIBRARY, 'All media', 'Show', 'Rock', 'Jingles');
			await waitForTree(LIBRARY_B, 'All media', 'Show');

			await folderMenu(LIBRARY, 'Rock', 'Delete');
			await waitUntil('the question', async () =>
				(await dialogText()).includes('Delete "Rock" and its subfolders?')
			);
			await answer('Delete');
			await waitForTree(LIBRARY, 'All media', 'Show', 'Jingles');
		});

		it('moves a song to a folder it is dropped on, which lights up with nothing moving, and adds it with Ctrl', async () => {
			const show = await folderId('Show');
			const jingles = await folderId('Show', 'Jingles');
			await openFolder(LIBRARY, 'All media');
			const before = await places();

			const drop = await dragTo(await rowIn(SONGS, 'Help'), await treeButton(LIBRARY, 'Show'));
			try {
				await waitUntil('Show to light up', () => isHighlighted(LIBRARY, 'Show'));
				assert.deepEqual(await places(), before);
			} finally {
				await drop();
			}
			await waitUntil('Help in Show', async () => (await songsOf(show)).includes('Help'));
			assert.ok((await page('', 0)).items.some((item) => item.title === 'Help'));
			assert.equal(await isHighlighted(LIBRARY, 'Show'), false);

			await openFolder(LIBRARY, 'Show');
			await waitForRows(SONGS, 'Help');
			const intoJingles = await dragTo(
				await rowIn(SONGS, 'Help'),
				await treeButton(LIBRARY, 'Jingles')
			);
			await intoJingles();
			await waitUntil('Help moved to Jingles', async () =>
				(await songsOf(jingles)).includes('Help')
			);
			assert.deepEqual(await songsOf(show), []);
			await waitUntil('the empty state', async () =>
				(await texts(LIBRARY))[0]?.includes('This folder is empty')
			);

			await openFolder(LIBRARY, 'Jingles');
			await waitForRows(SONGS, 'Help');
			const backToShow = await dragTo(
				await rowIn(SONGS, 'Help'),
				await treeButton(LIBRARY, 'Show')
			);
			await backToShow({ ctrlKey: true });
			await waitUntil('Help in Show too', async () => (await songsOf(show)).includes('Help'));
			assert.deepEqual(await songsOf(jingles), ['Help']);
		});

		it('moves a song to the line in a second Library window, and both windows follow', async () => {
			const show = await folderId('Show');
			const jingles = await folderId('Show', 'Jingles');
			await addTo(jingles, 'Yesterday');
			await waitForRows(SONGS, 'Help', 'Yesterday');
			await openFolder(LIBRARY_B, 'Show');
			await waitForRows(SONGS_B, 'Help');
			const target = await rowIn(SONGS_B, 'Help');
			const to = { x: target.x, y: target.top + 4 };

			const drop = await dragTo(await rowIn(SONGS, 'Yesterday'), to);
			try {
				await waitUntil('the line in the other window', async () =>
					app.ui.executeScript<boolean>(
						`return document.querySelector(arguments[0])?.style.top === '0px';`,
						`${LIBRARY_B} [data-drop-line]`
					)
				);
				assert.equal(await lineAt(), null);
			} finally {
				await drop();
			}

			await waitForRows(SONGS_B, 'Yesterday', 'Help');
			await waitForRows(SONGS, 'Help');
			assert.deepEqual(await songsOf(show), ['Yesterday', 'Help']);
			assert.deepEqual(await songsOf(jingles), ['Help']);
		});

		it('goes through the folders that show with Up and Down, folds and unfolds with Left and Right, selects nothing, and keeps the row in view with nothing moving', async () => {
			const longList = Array.from(
				{ length: 20 },
				(_, index) => `Zone ${String(index + 1).padStart(2, '0')}`
			);
			for (const name of longList) {
				await app.inspect.call('rpc', {
					command: 'library_create_folder',
					args: { parentId: null, name }
				});
			}
			const waitForOpen = (name: string) =>
				waitUntil(`${name} to open with the focus`, () =>
					app.ui.executeScript<boolean>(
						`const open = document.querySelector(arguments[0]);
							return open === document.activeElement && open.textContent.trim() === arguments[1];`,
						`${tree(LIBRARY)} [aria-current="true"]`,
						name
					)
				);
			/** WebKit scrolls smoothly on a key, in about 100 ms. */
			const SCROLLED_MS = 300;
			const press = async (key: string, times: number) => {
				for (let i = 0; i < times; i++) await app.ui.press(key);
			};
			/** Where the parts of the folder tree are, and whether the open folder is in view in it. */
			const treePlaces = () =>
				app.ui.executeScript<{ places: Place[]; openInView: boolean; scrollTop: number }>(
					`const nav = document.querySelector(arguments[0]);
					const list = nav.querySelector('ul');
					const places = [nav, list, nav.querySelector(':scope > button')].map((element) => {
						const { x, y, width, height } = element.getBoundingClientRect();
						return { x, y, width, height };
					});
					const row = nav.querySelector('[aria-current="true"]').getBoundingClientRect();
					const view = list.getBoundingClientRect();
					return {
						places,
						openInView: row.top >= view.top && row.bottom <= view.bottom,
						scrollTop: list.scrollTop
					};`,
					tree(LIBRARY)
				);
			const folded = ['All media', 'Show', ...longList];
			const unfolded = ['All media', 'Show', 'Jingles', ...longList];
			await waitForTree(LIBRARY, ...unfolded);
			await openFolder(LIBRARY, 'All media');
			await waitUntil('the songs of All media', async () => (await texts(SONGS)).length > 2);
			const before = await places();
			const { places: treeBefore } = await treePlaces();

			await app.ui.press(KEYS.down);
			await waitForOpen('Show');
			await waitForRows(SONGS, 'Yesterday', 'Help');
			await app.ui.press(KEYS.down);
			await waitForOpen('Jingles');
			await waitForRows(SONGS, 'Help');
			for (const modifier of [KEYS.alt, KEYS.shift, KEYS.ctrl]) {
				await app.ui.press(modifier, KEYS.down);
			}
			await sleep(SCROLLED_MS);
			assert.equal((await treePlaces()).scrollTop, 0, 'a key that does nothing scrolls nothing');
			await waitForOpen('Jingles');
			await app.ui.press(KEYS.up);
			await waitForOpen('Show');
			await press(KEYS.up, 2);
			await waitForOpen('All media');

			await app.ui.press(KEYS.down);
			await waitForOpen('Show');
			await app.ui.press(ARROW_LEFT);
			await waitForTree(LIBRARY, ...folded);
			await waitForOpen('Show');
			await app.ui.press(ARROW_RIGHT);
			await waitForTree(LIBRARY, ...unfolded);
			await waitForOpen('Show');
			await app.ui.press(ARROW_RIGHT);
			await waitForOpen('Jingles');
			await app.ui.press(ARROW_LEFT);
			await waitForOpen('Show');
			await app.ui.press(KEYS.up);
			await waitForOpen('All media');

			await toggleFolder('Show', 'Hide');
			await waitForTree(LIBRARY, ...folded);
			await app.ui.press(KEYS.down);
			await waitForOpen('Zone 01');
			await app.ui.press(KEYS.up);
			await waitForOpen('Show');
			assert.deepEqual(await treeNames(LIBRARY), folded);

			await press(KEYS.down, longList.length + 3);
			await waitForOpen('Zone 20');
			const atTheEnd = await treePlaces();
			assert.ok(atTheEnd.scrollTop > 0, 'the tree scrolls to the last folder');
			assert.ok(atTheEnd.openInView, 'the last folder is in view');
			assert.deepEqual(atTheEnd.places, treeBefore);

			await press(KEYS.up, folded.length + 2);
			await waitForOpen('All media');
			await waitUntil('the songs of All media', async () => (await texts(SONGS)).length > 2);
			const atTheTop = await treePlaces();
			assert.ok(atTheTop.openInView, 'All media is in view');
			assert.deepEqual(atTheTop.places, treeBefore);
			assert.deepEqual(await places(), before);
			assert.deepEqual(await texts(SELECTED), []);

			await toggleFolder('Show', 'Show');
			for (const name of longList) {
				await app.inspect.call('rpc', {
					command: 'library_delete_folder',
					args: { folderId: await folderId(name) }
				});
			}
			await waitForTree(LIBRARY, 'All media', 'Show', 'Jingles');
		});

		it('searches the open folder or the whole library, and the switch hides in All media with nothing moving', async () => {
			const scopeShown = () =>
				app.ui.executeScript<boolean>(
					`return getComputedStyle(document.querySelector(arguments[0])).visibility === 'visible';`,
					`${LIBRARY} select`
				);
			const setScope = (value: string) =>
				app.ui.executeScript(
					`const select = document.querySelector(arguments[0]);
					select.value = arguments[1];
					select.dispatchEvent(new Event('change', { bubbles: true }));
					return null;`,
					`${LIBRARY} select`,
					value
				);
			const search = (text: string) =>
				app.ui.executeScript(
					`const input = document.querySelector(arguments[0]);
					input.value = arguments[1];
					input.dispatchEvent(new Event('input', { bubbles: true }));
					return null;`,
					`${LIBRARY} input[type="search"]`,
					text
				);
			await openFolder(LIBRARY, 'All media');
			assert.equal(await scopeShown(), false);
			const inAllMedia = await places();

			await openFolder(LIBRARY_B, 'All media');
			await openFolder(LIBRARY, 'Show');
			await waitForRows(SONGS, 'Yesterday', 'Help');
			assert.equal(await scopeShown(), true);
			assert.deepEqual(await places(), inAllMedia);

			await search('file-0001');
			await waitUntil('no match in Show', async () =>
				(await texts(LIBRARY))[0]?.includes('No songs match')
			);
			await setScope('library');
			await waitUntil('matches in the whole library', async () => (await texts(SONGS)).length > 0);
			assert.ok((await texts(SONGS)).every((row) => row.startsWith('file-0001')));

			await setScope('list');
			await search('');
			await waitForRows(SONGS, 'Yesterday', 'Help');
			await openFolder(LIBRARY_B, 'Show');
		});

		it('asks before removing from a folder, stops asking with "Don\'t ask again", and the setting of either window asks again', async () => {
			const show = await folderId('Show');
			const askSetting = async () =>
				(await storeState('host', 'streamline:settings@1'))['library.askBeforeRemovingFromFolder'];

			await songMenu(SONGS, 'Yesterday', 'Remove from this folder');
			await waitUntil('the question', async () =>
				(await dialogText()).includes('Remove 1 song from "Show"?')
			);
			await clickText(`${DIALOG} label`, "Don't ask again");
			await answer('Remove from this folder');
			await waitForNoDialog();
			await waitForRows(SONGS, 'Help');
			await waitUntil('the setting off', async () => (await askSetting()) === false);

			await songMenu(SONGS, 'Help', 'Remove from this folder');
			await waitUntil('Show to be empty', async () => (await songsOf(show)).length === 0);
			assert.deepEqual(await texts(DIALOG), []);

			await app.ui.click(`${LIBRARY_B} button[title="Settings"]`);
			const setting = `${DIALOG} [role="switch"]`;
			await waitUntil('the setting', async () =>
				(await dialogText()).includes('Ask before removing from a folder')
			);
			assert.equal(
				await app.ui.executeScript<boolean>(
					'return document.querySelector(arguments[0]).checked;',
					setting
				),
				false
			);
			await clickText(`${DIALOG} label`, 'Ask before removing from a folder');
			await answer('Save');
			await waitForNoDialog();
			await waitUntil('the setting on', async () => (await askSetting()) === true);

			await addTo(show, 'Help');
			await waitForRows(SONGS_B, 'Help');
			await songMenu(SONGS_B, 'Help', 'Remove from this folder');
			await waitUntil('the question again', async () =>
				(await dialogText()).includes('Remove 1 song from "Show"?')
			);
			await answer('Cancel');
			await waitForNoDialog();
			assert.deepEqual(await songsOf(show), ['Help']);
		});

		it('opens each window on its own folder after a restart, and All media when that folder was deleted', async () => {
			const jingles = await folderId('Show', 'Jingles');
			const show = await folderId('Show');
			await openFolder(LIBRARY, 'Jingles');
			await waitUntil('the open folders to be kept', async () => {
				const layout = await app.inspect.call<{
					instances: { id: string; settingsJson: string }[];
				}>('rpc', { command: 'layout_active', args: {} });
				const kept = (instanceId: string) =>
					JSON.parse(layout.instances.find(({ id }) => id === instanceId)?.settingsJson ?? '{}')
						.folderId;
				return kept('library-a') === jingles && kept('library-b') === show;
			});

			await restart();
			await waitUntil('Jingles open', async () => (await openFolderName(LIBRARY)) === 'Jingles');
			await waitUntil('Show open', async () => (await openFolderName(LIBRARY_B)) === 'Show');

			await folderMenu(LIBRARY, 'Jingles', 'Delete');
			await answer('Delete');
			await waitUntil(
				'All media in the window that had Jingles',
				async () => (await openFolderName(LIBRARY)) === 'All media'
			);
			assert.equal(await openFolderName(LIBRARY_B), 'Show');

			await restart();
			await waitUntil(
				'All media open',
				async () => (await openFolderName(LIBRARY)) === 'All media'
			);
			await waitUntil('Show open', async () => (await openFolderName(LIBRARY_B)) === 'Show');
		});

		describe('drags from the file manager', () => {
			let pop: string;
			let rock: string;
			let loose: string;

			/** A place on the empty part of the tree. */
			const emptyPartOf = (libraryWindow: string) =>
				app.ui.executeScript<{ x: number; y: number }>(
					`const { x, width, bottom } = document.querySelector(arguments[0]).getBoundingClientRect();
					return { x: x + width / 2, y: bottom - 10 };`,
					`${tree(libraryWindow)} [data-folder-tree]`
				);

			/** The places in the tree column that are not in the tree: "New folder" and the gaps around it. */
			const besideTree = (libraryWindow: string) =>
				app.ui.executeScript<Record<string, { x: number; y: number }>>(
					`const column = document.querySelector(arguments[0]);
					const tree = column.querySelector('[data-folder-tree]').getBoundingClientRect();
					const button = column.querySelector(':scope > button').getBoundingClientRect();
					const x = button.x + button.width / 2;
					const y = button.y + button.height / 2;
					return {
						button: { x, y },
						above: { x, y: (tree.bottom + button.top) / 2 },
						below: { x, y: button.bottom + 3 },
						left: { x: button.left - 3, y },
						right: { x: button.right + 3, y },
						leftOfTheTree: { x: tree.left - 3, y: tree.top + 10 },
						rightOfTheTree: { x: tree.right + 3, y: tree.top + 10 }
					};`,
					tree(libraryWindow)
				);

			/** What lights up in the window: folders in the tree, the tree itself, and the list. */
			const targets = (libraryWindow: string) =>
				app.ui.executeScript<{ folders: string[]; tree: boolean; list: boolean }>(
					`const libraryWindow = document.querySelector(arguments[0]);
					const list = libraryWindow.querySelector('[data-library-list]');
					return {
						folders: [...libraryWindow.querySelectorAll('[data-highlighted]')]
							.map((row) => row.textContent.trim()),
						tree: libraryWindow.querySelector('[data-folder-tree]').classList.contains('ring-2'),
						list: list.classList.contains('ring-2') || !!list.querySelector('[data-drop-line]')
					};`,
					libraryWindow
				);
			const NOTHING = { folders: [], tree: false, list: false };
			const waitForTargets = (libraryWindow: string, expected: object, place = 'the pointer') =>
				waitUntil(`the targets ${JSON.stringify(expected)} at ${place}`, async () =>
					isDeepStrictEqual(await targets(libraryWindow), expected)
				);

			const drag = (paths: string[], at: { x: number; y: number }) =>
				app.inspect.call('drag_files', { paths, x: at.x, y: at.y });
			const drop = (paths: string[], at: { x: number; y: number }) =>
				app.inspect.call('drop_files', { paths, at: { x: at.x, y: at.y } });
			const waitForSongsOf = (folder: string, ...titles: string[]) =>
				waitUntil(`the songs ${titles.join(', ')}`, async () => {
					const songs = await songsOf(folder);
					return isDeepStrictEqual(songs, titles);
				});

			before(async () => {
				const from = path.join(path.dirname(music), 'file-manager');
				pop = path.join(from, 'Pop');
				rock = path.join(from, 'Rock');
				loose = path.join(from, 'Loose.wav');
				await mkdir(path.join(pop, 'Live'), { recursive: true });
				await mkdir(rock);
				for (const file of [
					loose,
					path.join(pop, 'Angel.wav'),
					path.join(pop, 'Live', 'Bravo.wav'),
					path.join(rock, 'Cobra.wav')
				]) {
					await writeFile(file, silentWav(SHORT_SONG_SECONDS));
				}
				await waitForTree(LIBRARY, 'All media', 'Show');
				await waitForTree(LIBRARY_B, 'All media', 'Show');
			});

			/** Where the column of the tree and everything in it is. */
			const columnPlaces = () =>
				app.ui.executeScript<Place[]>(
					`return [...document.querySelectorAll(arguments[0])].map((element) => {
						const { x, y, width, height } = element.getBoundingClientRect();
						return { x, y, width, height };
					});`,
					`${tree(LIBRARY)}, ${tree(LIBRARY)} ul, ${tree(LIBRARY)} li, ${tree(LIBRARY)} button`
				);

			it('shows where files and folders would go in the tree, in the window under the pointer only, with nothing moving', async () => {
				const show = await treeButton(LIBRARY, 'Show');
				const empty = await emptyPartOf(LIBRARY);
				const before = await places();
				const treeBefore = await columnPlaces();

				for (const [paths, at, expected] of [
					[[pop], show, { ...NOTHING, folders: ['Show'] }],
					[[loose], show, { ...NOTHING, folders: ['Show'] }],
					[[pop], empty, { ...NOTHING, tree: true }],
					[[loose], empty, { ...NOTHING, folders: ['All media'] }],
					[[pop, loose], empty, { folders: ['All media'], tree: true, list: false }]
				] as const) {
					await drag([...paths], at);
					await waitForTargets(LIBRARY, expected);
					assert.deepEqual(await targets(LIBRARY_B), NOTHING);
					assert.deepEqual(await places(), before);
					assert.deepEqual(await columnPlaces(), treeBefore);
				}

				await drag([pop], await emptyPartOf(LIBRARY_B));
				await waitForTargets(LIBRARY_B, { ...NOTHING, tree: true });
				assert.deepEqual(await targets(LIBRARY), NOTHING);
			});

			it('makes a folder dropped on the empty part of the tree a top-level folder, with the songs of its subfolders', async () => {
				await drop([pop], await emptyPartOf(LIBRARY));

				await waitUntil('the question', async () =>
					(await dialogText()).includes('Add this folder at the top level?')
				);
				assert.deepEqual(await targets(LIBRARY), NOTHING);
				assert.deepEqual(await targets(LIBRARY_B), NOTHING);
				await answer('Add');
				await waitForTree(LIBRARY, 'All media', 'Show', 'Pop');
				await waitForSongsOf(await folderId('Pop'), 'Angel', 'Bravo');
			});

			it('asks about a name that is taken, and puts the loose file of the same drop in All media', async () => {
				await drop([pop, loose], await emptyPartOf(LIBRARY));

				await waitUntil('the question', async () =>
					(await dialogText()).includes('Add this folder at the top level?')
				);
				await app.ui.click(`${DIALOG} input[type="checkbox"]`);
				await answer('Add');
				await waitUntil('the question about the name', async () =>
					(await dialogText()).includes('This name is taken')
				);
				await answer('Use "Pop (1)"');
				await waitForTree(LIBRARY, 'All media', 'Show', 'Pop', 'Pop (1)');
				await waitForSongsOf(await folderId('Pop (1)'), 'Angel');
				await waitUntil(
					'Live in Pop (1)',
					async () =>
						(await songsOf(await folderId('Pop (1)', 'Live').catch(() => ALL_MEDIA))).join() ===
						'Bravo'
				);
				await waitUntil('Loose in All media', async () => (await page('Loose', 0)).total === 1);
				assert.deepEqual(await songsOf(await folderId('Pop')), ['Angel', 'Bravo']);
			});

			it('makes a folder dropped on a folder a subfolder of it without a question when it has no subfolders', async () => {
				const show = await folderId('Show');
				const before = await songsOf(show);

				await drop([rock, loose], await treeButton(LIBRARY, 'Show'));

				await waitForSongsOf(show, ...before, 'Loose');
				await waitForSongsOf(await folderId('Show', 'Rock'), 'Cobra');
				assert.deepEqual(await texts(DIALOG), []);
			});

			it('counts "New folder" and the gaps around it as the empty part of the tree, with nothing moving', async () => {
				const before = await places();
				const columnBefore = await columnPlaces();
				for (const [name, at] of Object.entries(await besideTree(LIBRARY))) {
					await drag([rock, loose], at);
					await waitForTargets(LIBRARY, { folders: ['All media'], tree: true, list: false }, name);
					await drag([rock], at);
					await waitForTargets(LIBRARY, { ...NOTHING, tree: true }, name);
					assert.deepEqual(await places(), before);
					assert.deepEqual(await columnPlaces(), columnBefore);
				}

				await drop([rock], (await besideTree(LIBRARY)).button);
				await waitForTree(LIBRARY, 'All media', 'Show', 'Pop', 'Pop (1)', 'Rock');
				await waitForSongsOf(await folderId('Rock'), 'Cobra');
				assert.deepEqual(await texts(DIALOG), []);
			});

			it('moves a folder of the library to the top level when it is let go on "New folder", which still makes a new folder with a click', async () => {
				const rockId = await folderId('Rock');
				await app.inspect.call('rpc', {
					command: 'library_move_folder',
					args: {
						folderId: rockId,
						parentId: await folderId('Pop'),
						line: null,
						onClash: 'refuse'
					}
				});
				await waitForTree(LIBRARY, 'All media', 'Show', 'Pop', 'Pop (1)');
				await toggleFolder('Pop', 'Show');
				await waitForTree(LIBRARY, 'All media', 'Show', 'Pop', 'Rock', 'Pop (1)');

				const letGo = await dragTo(
					await treeButton(LIBRARY, 'Rock'),
					(await besideTree(LIBRARY)).button
				);
				try {
					await waitForTargets(LIBRARY, { ...NOTHING, tree: true });
				} finally {
					await letGo();
				}
				await waitForTree(LIBRARY, 'All media', 'Show', 'Pop', 'Pop (1)', 'Rock');
				assert.equal(await folderId('Rock'), rockId);
				assert.deepEqual(await texts(DIALOG), []);

				await clickText(`${tree(LIBRARY)} button`, 'New folder');
				await createFolder('Zulu');
				await waitForTree(LIBRARY, 'All media', 'Show', 'Pop', 'Pop (1)', 'Rock', 'Zulu');
			});

			describe('the order of the folders', () => {
				/** A place on the top or the bottom edge of the row of a folder, where a line would show. */
				const edgeOf = (libraryWindow: string, name: string, edge: 'above' | 'below') =>
					waitUntil(`the ${edge} edge of ${name}`, () =>
						app.ui.executeScript<{ x: number; y: number } | null>(
							`const row = [...document.querySelectorAll(arguments[0])]
								.find((element) => element.textContent.trim() === arguments[1])?.closest('li');
							if (!row) return null;
							const { x, y, width, height } = row.getBoundingClientRect();
							return { x: x + width / 2, y: arguments[2] === 'above' ? y + 3 : y + height - 3 };`,
							`${tree(libraryWindow)} [data-folder-row]`,
							name,
							edge
						)
					);

				/** The lines that show in the tree of the window, each at the row it is drawn in. */
				const dropLines = (libraryWindow: string) =>
					app.ui.executeScript<{ row: string; edge: string }[]>(
						`return [...document.querySelectorAll(arguments[0] + ' [data-folder-drop-line]')]
							.map((line) => ({
								row: line.closest('li').querySelector('[data-folder-row]').textContent.trim(),
								edge: line.dataset.edge
							}));`,
						tree(libraryWindow)
					);
				const waitForLine = (libraryWindow: string, row: string, edge: string) =>
					waitUntil(`the line ${edge} ${row}`, async () =>
						isDeepStrictEqual(await dropLines(libraryWindow), [{ row, edge }])
					);

				/** The names of the folders at the top level, in the order the host keeps them. */
				const topLevel = async () =>
					(await libraryFolders()).map((folder) => (isRecord(folder) ? folder.name : null));

				const fusionOrder = ['All media', 'Show', 'Pop', 'Fusion', 'Pop (1)', 'Rock', 'Zulu'];

				it('makes a folder from the file manager a folder at the line between two folders, with the loose files of the drop in All media, and the other window follows', async () => {
					const from = path.dirname(pop);
					const fusion = path.join(from, 'Fusion');
					const solo = path.join(from, 'Solo.wav');
					await mkdir(fusion);
					await writeFile(path.join(fusion, 'Dub.wav'), silentWav(SHORT_SONG_SECONDS));
					await writeFile(solo, silentWav(SHORT_SONG_SECONDS));
					const before = await places();
					const treeBefore = await columnPlaces();
					const between = await edgeOf(LIBRARY, 'Pop (1)', 'above');

					await drag([fusion, solo], between);
					await waitForLine(LIBRARY, 'Pop (1)', 'above');
					await waitForTargets(LIBRARY, { ...NOTHING, folders: ['All media'] });
					assert.deepEqual(await dropLines(LIBRARY_B), []);
					assert.deepEqual(await places(), before);
					assert.deepEqual(await columnPlaces(), treeBefore);
					assert.deepEqual(await topLevel(), ['Show', 'Pop', 'Pop (1)', 'Rock', 'Zulu']);

					await drop([fusion, solo], between);
					await waitForTree(LIBRARY, ...fusionOrder);
					await waitForTree(LIBRARY_B, ...fusionOrder);
					await waitForSongsOf(await folderId('Fusion'), 'Dub');
					await waitUntil('Solo in All media', async () => (await page('Solo', 0)).total === 1);
					assert.deepEqual(await dropLines(LIBRARY), []);
					assert.deepEqual(await texts(DIALOG), []);
				});

				it('moves a folder of the library to the line between two others, which shows with nothing moving, and keeps the order in the other window and after a restart', async () => {
					const zulu = await folderId('Zulu');
					const moved = ['All media', 'Show', 'Zulu', 'Pop', 'Fusion', 'Pop (1)', 'Rock'];
					const before = await places();
					const treeBefore = await columnPlaces();
					const between = await edgeOf(LIBRARY, 'Pop', 'above');

					const letGo = await dragTo(await treeButton(LIBRARY, 'Zulu'), between);
					try {
						await waitForLine(LIBRARY, 'Pop', 'above');
						assert.deepEqual(await targets(LIBRARY), NOTHING);
						assert.deepEqual(await dropLines(LIBRARY_B), []);
						assert.deepEqual(await places(), before);
						assert.deepEqual(await columnPlaces(), treeBefore);
						await waitForTree(LIBRARY, ...fusionOrder);
					} finally {
						await letGo();
					}

					await waitForTree(LIBRARY, ...moved);
					await waitForTree(LIBRARY_B, ...moved);
					assert.equal(await folderId('Zulu'), zulu);
					assert.deepEqual(await dropLines(LIBRARY), []);

					await restart();
					await waitForTree(LIBRARY, ...moved);
					await waitForTree(LIBRARY_B, ...moved);
				});

				it('sorts the top level by name from the menu of All media, and Undo puts the order back, with nothing moving', async () => {
					const unsorted = ['All media', 'Show', 'Zulu', 'Pop', 'Fusion', 'Pop (1)', 'Rock'];
					const sorted = ['All media', 'Fusion', 'Pop', 'Pop (1)', 'Rock', 'Show', 'Zulu'];
					const before = await places();
					assert.deepEqual(await texts(`${STATUS} button`), []);

					await rightClick(`${tree(LIBRARY)} button`, 'All media');
					await clickText('[role="menuitem"]', 'Sort folders by name');

					await waitForTree(LIBRARY, ...sorted);
					await waitForTree(LIBRARY_B, ...sorted);
					await waitUntil(
						'the Undo button',
						async () => (await texts(`${STATUS} button`))[0] === 'Undo'
					);
					assert.deepEqual(await places(), before);

					await app.ui.click(`${STATUS} button`);

					await waitForTree(LIBRARY, ...unsorted);
					await waitForTree(LIBRARY_B, ...unsorted);
					await waitUntil('Undo to go', async () => (await texts(`${STATUS} button`)).length === 0);
					assert.deepEqual(await places(), before);

					await app.inspect.call('rpc', {
						command: 'library_delete_folder',
						args: { folderId: await folderId('Fusion') }
					});
					await waitForTree(LIBRARY, 'All media', 'Show', 'Zulu', 'Pop', 'Pop (1)', 'Rock');
				});

				describe('a dragged folder, and Undo', () => {
					const others = ['Show', 'Zulu', 'Pop', 'Pop (1)', 'Rock'];
					const folded = ['All media', 'Week', 'Tuesday', ...others];
					const unfolded = [
						'All media',
						'Week',
						'monday',
						'tuesday',
						'evening',
						'Tuesday',
						...others
					];
					const UNDO = `${STATUS} button`;

					const create = (parentId: string | null, name: string) =>
						app.inspect.call<string>('rpc', {
							command: 'library_create_folder',
							args: { parentId, name }
						});

					/** Every folder in the order of the tree, each with its entries. */
					const wholeTree = async () => {
						const entriesOf = async (folder: string) =>
							(
								await app.inspect.call<Page>('rpc', {
									command: 'library_page',
									args: { folderId: folder, text: '', offset: 0 }
								})
							).items.map(({ entryId, title }) => ({ entryId, title }));
						const read = async (folders: unknown): Promise<unknown[]> => {
							const all: unknown[] = [];
							for (const folder of Array.isArray(folders) ? folders : []) {
								assert.ok(isRecord(folder) && typeof folder.id === 'string');
								all.push({
									id: folder.id,
									name: folder.name,
									entries: await entriesOf(folder.id),
									children: await read(folder.children)
								});
							}
							return all;
						};
						return read(await libraryFolders());
					};

					/** The bottom of the row of `evening`, just right of where the names of a level start. */
					const underEvening = async (level: number) => {
						const { y } = await edgeOf(LIBRARY, 'evening', 'below');
						const left = await app.ui.executeScript<number>(
							`return [...document.querySelectorAll(arguments[0])]
								.find((element) => element.textContent.trim() === 'evening')
								.closest('li').getBoundingClientRect().x;`,
							`${tree(LIBRARY)} [data-folder-row]`
						);
						return { x: left + 20 + level * 12 + 4, y };
					};

					/** How far from the left of its row the line starts. */
					const lineStart = () =>
						app.ui.executeScript<number>(
							`const line = document.querySelector(arguments[0]);
							return line.getBoundingClientRect().x - line.closest('li').getBoundingClientRect().x;`,
							`${tree(LIBRARY)} [data-folder-drop-line]`
						);

					const waitForUndo = (shows: boolean) =>
						waitUntil(`Undo to ${shows ? 'show' : 'go'}`, async () =>
							isDeepStrictEqual(await texts(UNDO), shows ? ['Undo'] : [])
						);

					/** Drags `tuesday` out of Week to the line above it, and merges it into the other one. */
					const mergeAboveWeek = async () => {
						const letGo = await dragTo(
							await treeButton(LIBRARY, 'tuesday'),
							await edgeOf(LIBRARY, 'Week', 'above')
						);
						try {
							await waitForLine(LIBRARY, 'Week', 'above');
						} finally {
							await letGo();
						}
						await waitUntil('the question about the name', async () =>
							(await dialogText()).includes('A folder named "Tuesday" is already there.')
						);
						assert.ok((await dialogText()).includes('You can split them again with Undo.'));
						await answer('Merge');
						await waitForTree(LIBRARY, 'All media', 'Tuesday', 'Week', 'monday', ...others);
					};

					before(async () => {
						const week = await create(null, 'Week');
						const other = await create(null, 'Tuesday');
						await create(week, 'monday');
						const tuesday = await create(week, 'tuesday');
						await addTo(tuesday, 'Angel', 'Bravo');
						await addTo(await create(tuesday, 'evening'), 'Cobra');
						await addTo(other, 'Dub');
						await addTo(await create(other, 'Evening'), 'Solo');
						const line = { beforeFolderId: await folderId('Show') };
						for (const moved of [week, other]) {
							await app.inspect.call('rpc', {
								command: 'library_move_folder',
								args: { folderId: moved, parentId: null, line, onClash: 'refuse' }
							});
						}
						await waitForTree(LIBRARY, ...folded);
						await toggleFolder('Week', 'Show');
						await toggleFolder('tuesday', 'Show');
						await waitForTree(LIBRARY, ...unfolded);
					});

					it('has a line below the last subfolder for each folder that ends there, by how far left the pointer is, with nothing moving, and Escape cancels', async () => {
						const before = await wholeTree();
						const placesBefore = await places();
						const treeBefore = await columnPlaces();
						const show = await treeButton(LIBRARY, 'Show');

						for (const level of [2, 1, 0]) {
							const letGo = await dragTo(show, await underEvening(level));
							try {
								await waitForLine(LIBRARY, 'evening', 'below');
								assert.equal(await lineStart(), level * 12);
								assert.deepEqual(await places(), placesBefore);
								assert.deepEqual(await columnPlaces(), treeBefore);
								await app.ui.press(KEYS.escape);
								await waitUntil(
									'the line to go',
									async () => (await dropLines(LIBRARY)).length === 0
								);
							} finally {
								await letGo();
							}
							assert.deepEqual(await wholeTree(), before);
							assert.deepEqual(await columnPlaces(), treeBefore);
						}
					});

					it('drops a folder after an unfolded folder, and Undo puts it back with the button and with Ctrl+Z', async () => {
						const before = await wholeTree();
						const placesBefore = await places();
						const dropAfterWeek = async () => {
							const letGo = await dragTo(await treeButton(LIBRARY, 'Zulu'), await underEvening(0));
							await letGo();
							await waitForTree(
								LIBRARY,
								...unfolded.slice(0, 5),
								'Zulu',
								'Tuesday',
								...others.filter((name) => name !== 'Zulu')
							);
							await waitForUndo(true);
							assert.deepEqual(await places(), placesBefore);
						};

						await dropAfterWeek();
						assert.equal(
							await app.ui.executeScript<string>(
								'return document.querySelector(arguments[0]).title;',
								UNDO
							),
							'Put the folder back where it was'
						);
						await app.ui.click(UNDO);
						await waitForTree(LIBRARY, ...unfolded);
						await waitForTree(LIBRARY_B, ...folded);
						await waitForUndo(false);
						assert.deepEqual(await wholeTree(), before);
						assert.deepEqual(await places(), placesBefore);

						await dropAfterWeek();
						await app.ui.press(KEYS.ctrl, 'z');
						await waitForTree(LIBRARY, ...unfolded);
						await waitForUndo(false);
						assert.deepEqual(await wholeTree(), before);
					});

					it('moves the folder that a dragged one merges into to the line, and Undo splits them again, each with its songs, subfolders and place', async () => {
						const before = await wholeTree();
						const placesBefore = await places();
						const treeBefore = await columnPlaces();

						await mergeAboveWeek();
						await waitForTree(LIBRARY_B, 'All media', 'Tuesday', 'Week', ...others);
						assert.deepEqual(await songsOf(await folderId('Tuesday')), ['Dub', 'Angel', 'Bravo']);
						assert.deepEqual(await songsOf(await folderId('Tuesday', 'Evening')), [
							'Solo',
							'Cobra'
						]);
						await waitForUndo(true);
						assert.deepEqual(await places(), placesBefore);

						await app.ui.press(KEYS.ctrl, 'z');
						await waitForTree(LIBRARY, ...unfolded);
						await waitForTree(LIBRARY_B, ...folded);
						await waitForUndo(false);
						assert.deepEqual(await wholeTree(), before);
						assert.deepEqual(await places(), placesBefore);
						assert.deepEqual(await columnPlaces(), treeBefore);
					});

					it('splits a merge without a song that left the library since, and says so with nothing moving', async () => {
						const extra = path.join(music, 'Extra.wav');
						await writeFile(extra, silentWav(SHORT_SONG_SECONDS));
						await add([extra]);
						await waitUntil('Extra', async () => (await page('Extra', 0)).total === 1);
						await addTo(await folderId('Week', 'tuesday'), 'Extra');
						const placesBefore = await places();
						await mergeAboveWeek();
						await app.inspect.call('rpc', {
							command: 'library_remove_from_library',
							args: { folderId: ALL_MEDIA, entryIds: [await entryIdOf('Extra')] }
						});
						await waitForUndo(true);

						await app.ui.click(UNDO);

						await waitForTree(LIBRARY, ...unfolded);
						await waitUntil('the message', async () =>
							(await texts(TOASTS)).some((text) =>
								text.includes(
									'"tuesday" is back without 1 song that isn\'t in the merged folder any more.'
								)
							)
						);
						assert.deepEqual(await songsOf(await folderId('Week', 'tuesday')), ['Angel', 'Bravo']);
						assert.deepEqual(await songsOf(await folderId('Tuesday')), ['Dub']);
						assert.deepEqual(await places(), placesBefore);
						await toastsAreInPlace(app.ui);
						await app.ui.click(`${TOASTS} button[aria-label="Dismiss"]`);
						await waitUntil('no message', async () => (await texts(TOASTS)).length === 0);
					});

					it('leaves a merge whole and says why when a subfolder of it is gone', async () => {
						const placesBefore = await places();
						await mergeAboveWeek();
						await app.inspect.call('rpc', {
							command: 'library_delete_folder',
							args: { folderId: await folderId('Tuesday', 'Evening') }
						});
						const merged = await wholeTree();
						await waitForUndo(true);

						await app.ui.click(UNDO);

						await waitUntil('the reason', async () =>
							(await texts(TOASTS)).some((text) =>
								text.includes('"tuesday" can\'t be split off again')
							)
						);
						assert.deepEqual(await wholeTree(), merged);
						assert.deepEqual(await places(), placesBefore);
						await toastsAreInPlace(app.ui);
						await app.ui.click(`${TOASTS} button[aria-label="Dismiss"]`);
						await waitUntil('no message', async () => (await texts(TOASTS)).length === 0);

						for (const name of ['Week', 'Tuesday']) {
							await app.inspect.call('rpc', {
								command: 'library_delete_folder',
								args: { folderId: await folderId(name) }
							});
						}
						await waitForTree(LIBRARY, 'All media', ...others);
					});
				});
			});
		});

		it('gives the focus to the open folder when the folder that has it is deleted, so Down goes on in the tree and selects no song', async () => {
			const waitForFocus = (name: string) =>
				waitUntil(`${name} to have the focus`, () =>
					app.ui.executeScript<boolean>(
						`const tree = document.querySelector(arguments[0]);
						const { activeElement } = document;
						return tree.contains(activeElement) && activeElement.textContent.trim() === arguments[1];`,
						tree(LIBRARY),
						name
					)
				);
			await openFolder(LIBRARY, 'Zulu');
			await waitForFocus('Zulu');

			await folderMenu(LIBRARY, 'Zulu', 'Delete');
			await answer('Delete');
			await waitForTree(LIBRARY, 'All media', 'Show', 'Pop', 'Pop (1)', 'Rock');
			await waitForFocus('All media');
			await app.ui.press(KEYS.down);
			await waitForFocus('Show');
			assert.equal(await openFolderName(LIBRARY), 'Show');

			await app.ui.executeScript(
				`[...document.querySelectorAll(arguments[0])]
					.find((button) => button.textContent.trim() === 'Rock').focus();
				return null;`,
				`${tree(LIBRARY)} button`
			);
			await app.inspect.call('rpc', {
				command: 'library_delete_folder',
				args: { folderId: await folderId('Rock') }
			});
			await waitForTree(LIBRARY, 'All media', 'Show', 'Pop', 'Pop (1)');
			await waitForFocus('Show');
			await app.ui.press(KEYS.down);
			await waitForFocus('Pop');
			assert.equal(await openFolderName(LIBRARY), 'Pop');
			assert.deepEqual(await texts(SELECTED), []);
		});
	});

	describe('the compact view', () => {
		const COMPACT_ROW_HEIGHT = 24;
		const COMPACT_SONGS = 260;
		const DIALOG = '[role="dialog"]';
		const GEAR = `${LIBRARY} button[title="Settings"]`;
		const MISSING = "This file can't be found or read.";
		let songsFolder: string;
		let movedFolder: string;

		const compactTitle = (index: number) => `Compact ${String(index).padStart(3, '0')}`;

		const waitForNoDialog = () =>
			waitUntil('the dialog to close', async () => (await texts(DIALOG)).length === 0);

		const compactSwitch = () =>
			app.ui.executeScript<boolean>(
				`return [...document.querySelectorAll(arguments[0] + ' label')]
					.find((label) => label.textContent.trim() === 'Compact view')
					.querySelector('input').checked;`,
				DIALOG
			);

		/** Turns "Compact view" on or off in the settings dialog of the window, as the user does. */
		const setCompact = async (on: boolean) => {
			await app.ui.click(GEAR);
			await waitUntil('the settings dialog', async () => (await texts(DIALOG)).length > 0);
			if ((await compactSwitch()) !== on) {
				await clickText(`${DIALOG} label`, 'Compact view');
			}
			await waitUntil(
				`the switch to be ${on ? 'on' : 'off'}`,
				async () => (await compactSwitch()) === on
			);
			await clickText(`${DIALOG} button`, 'Save');
			await waitForNoDialog();
		};

		/** The rows that are in view as a whole, and the heights they have. */
		const rowsInView = () =>
			app.ui.executeScript<{ count: number; heights: number[] }>(
				`const list = document.querySelector(arguments[0] + ' [data-library-list]').getBoundingClientRect();
				const inView = [...document.querySelectorAll(arguments[0] + ' ul[aria-label="Songs"] li')]
					.map((row) => row.getBoundingClientRect())
					.filter((rect) => rect.top >= list.top - 0.5 && rect.bottom <= list.bottom + 0.5);
				return { count: inView.length, heights: [...new Set(inView.map((rect) => rect.height))] };`,
				LIBRARY
			);

		const waitForRowHeight = (height: number) =>
			waitUntil(`rows of ${height}px`, async () => {
				const { count, heights } = await rowsInView();
				return count > 0 && heights.length === 1 && heights[0] === height && count;
			});

		/** The song at the top of the list: the first row that is in view at all. */
		const topTitle = () =>
			app.ui.executeScript<string>(
				`const list = document.querySelector(arguments[0] + ' [data-library-list]').getBoundingClientRect();
				const row = [...document.querySelectorAll(arguments[0] + ' ul[aria-label="Songs"] li')]
					.find((candidate) => candidate.getBoundingClientRect().bottom > list.top + 1);
				return row.textContent.trim().slice(0, 11);`,
				LIBRARY
			);

		/** Where the controls are, which a switch of the view must not move. The first row is the one that gets another height. */
		const controls = async () => {
			const { search, addFiles, addFolder, menu, list, tree, status } = await places();
			return { search, addFiles, addFolder, menu, list, tree, status };
		};

		/** Whether each row of the songs that moved shows the error icon, from the top, and where it is. */
		const movedRows = () =>
			app.ui.executeScript<{ missing: boolean; y: number; height: number }[]>(
				`return [...document.querySelectorAll(arguments[0])]
					.filter((row) => row.textContent.trim().startsWith('Compact 00'))
					.map((row) => {
						const { y, height } = row.getBoundingClientRect();
						const icon = row.querySelector('[role="img"]');
						return { missing: icon?.getAttribute('aria-label') === arguments[1], y, height };
					});`,
				SONGS,
				MISSING
			);

		const waitForMovedRows = (missing: boolean) =>
			waitUntil(
				`the songs that moved to be ${missing ? 'grey' : 'normal'}`,
				async () => {
					const rows = await movedRows();
					return rows.length >= 5 && rows.every((row) => row.missing === missing) && rows;
				},
				15_000
			);

		before(async () => {
			songsFolder = path.join(app.dataDir, 'compact');
			movedFolder = path.join(app.dataDir, 'compact-moved');
			await mkdir(songsFolder);
			for (let index = 0; index < COMPACT_SONGS; index++) {
				await writeFile(
					path.join(songsFolder, `${compactTitle(index)}.wav`),
					taggedSilentWav(SHORT_SONG_SECONDS, compactTitle(index), 'Queen')
				);
			}
			await saveLayout({ ...moduleWindow('library', 20, 1), width: 520, height: 620 });
			await reloadPage();
			await waitUntil(
				'the library',
				async () =>
					(await texts(SONGS)).length > 0 || (await texts(LIBRARY))[0]?.includes('No songs yet'),
				SHELL_TIMEOUT_MS
			);
			const { items, total } = await page('', 0);
			await add([songsFolder], items[0]?.entryId ?? null);
			await waitUntil(
				'the songs to be added',
				async () =>
					(await imports()).length === 0 && (await page('', 0)).total === total + COMPACT_SONGS,
				30_000
			);
			await scrollListTo(0);
			await waitForFirstSongs(compactTitle(0), compactTitle(1));
		});

		it('draws about 1.8 times as many rows of 24 px in the same list, and goes back to rows of 44 px, with nothing moving', async () => {
			const normal = await waitForRowHeight(ROW_HEIGHT);
			const before = await controls();

			await setCompact(true);
			const compact = await waitForRowHeight(COMPACT_ROW_HEIGHT);

			assert.ok(compact / normal >= 1.6, `${compact} rows in view, against ${normal}`);
			assert.deepEqual(await controls(), before);
			await setCompact(false);
			assert.equal(await waitForRowHeight(ROW_HEIGHT), normal);
			assert.deepEqual(await controls(), before);
		});

		it('shows the title, then the artist and the length, on one line of 24 px in a compact row, and the artist under the title in a normal one', async () => {
			const parts = () =>
				app.ui.executeScript<Record<string, Place> & { artistClass: string }>(
					`const place = (element) => {
						const { x, y, width, height } = element.getBoundingClientRect();
						return { x, y, width, height };
					};
					const row = document.querySelector(arguments[0]);
					const [title, artist] = row.querySelectorAll('button > span > span');
					const length = row.querySelector('button > span:last-child');
					return {
						row: place(row),
						title: place(title),
						artist: place(artist),
						length: place(length),
						artistClass: artist.className
					};`,
					SONGS
				);

			const normal = await parts();
			assert.ok(normal.artist.y >= normal.title.y + normal.title.height - 1, 'under the title');
			assert.equal(normal.row.height, ROW_HEIGHT);

			await setCompact(true);
			await waitForRowHeight(COMPACT_ROW_HEIGHT);
			const compact = await parts();

			assert.equal(compact.row.height, COMPACT_ROW_HEIGHT);
			const middle = (place: Place) => place.y + place.height / 2;
			assert.ok(Math.abs(middle(compact.artist) - middle(compact.title)) <= 4, 'on the line');
			assert.ok(Math.abs(middle(compact.length) - middle(compact.title)) <= 4, 'on the line');
			assert.ok(compact.artist.x >= compact.title.x + compact.title.width - 1, 'after the title');
			assert.ok(compact.length.x >= compact.artist.x + compact.artist.width - 1, 'before the end');
			assert.ok(compact.artistClass.includes('text-primary-300'), 'in the muted colour');
			assert.ok(
				compact.title.y >= compact.row.y &&
					compact.title.y + compact.title.height <= compact.row.y + compact.row.height
			);
			await setCompact(false);
		});

		it('keeps the song at the top of the list, and the selection, on a switch of the view and back', async () => {
			await scrollListTo(30 * ROW_HEIGHT);
			await waitUntil('the songs in view', async () => (await topTitle()) === compactTitle(30));
			await app.ui.clickAt(await rowMiddle(compactTitle(32)));
			await waitForSelected(compactTitle(32));

			await setCompact(true);
			await waitForRowHeight(COMPACT_ROW_HEIGHT);
			assert.equal(await topTitle(), compactTitle(30));
			assert.equal((await listPlace()).scrollTop, 30 * COMPACT_ROW_HEIGHT);
			await waitForSelected(compactTitle(32));

			await setCompact(false);
			await waitForRowHeight(ROW_HEIGHT);
			assert.equal(await topTitle(), compactTitle(30));
			assert.equal((await listPlace()).scrollTop, 30 * ROW_HEIGHT);
			await waitForSelected(compactTitle(32));
			await scrollListTo(0);
		});

		it('selects songs and drags them to a line between compact rows, which shows the line, and switches back', async () => {
			await setCompact(true);
			await waitForRowHeight(COMPACT_ROW_HEIGHT);
			await app.ui.clickAt(await rowMiddle(compactTitle(2)));
			await app.ui.clickAt(await rowMiddle(compactTitle(4)), { modifiers: ['ctrl'] });
			await waitForSelected(compactTitle(2), compactTitle(4));
			const before = await controls();
			const below = await rowMiddle(compactTitle(8));
			const to = { x: below.x, y: below.y + COMPACT_ROW_HEIGHT / 2 };

			await dragAndHold(await rowMiddle(compactTitle(4)), to, async () => {
				const line = await waitUntil('the line', lineAt);
				assert.ok(Math.abs(line.y - to.y) <= 3, `the line is at ${line.y}, not at ${to.y}`);
				assert.equal(line.top, `${9 * COMPACT_ROW_HEIGHT}px`);
				assert.deepEqual(await controls(), before);
				const dimmed = await app.ui.executeScript<number>(
					`return [...document.querySelectorAll(arguments[0])].filter((row) => row.querySelector('.opacity-50')).length;`,
					SONGS
				);
				assert.equal(dimmed, 2);
			});

			const moved = [0, 1, 3, 5, 6, 7, 8, 2, 4, 9].map(compactTitle);
			await waitForFirstSongs(...moved);
			assert.deepEqual(await firstTitles(10), moved);
			assert.equal(await lineAt(), null);
			await waitForSelected(compactTitle(2), compactTitle(4));

			await setCompact(false);
			await waitForRowHeight(ROW_HEIGHT);
			await waitForSelected(compactTitle(2), compactTitle(4));
			assert.deepEqual(await firstTitles(10), moved);
		});

		it('turns songs that moved grey with the error icon in compact rows, which keep their height and place', async () => {
			await setCompact(true);
			await waitForRowHeight(COMPACT_ROW_HEIGHT);
			await scrollListTo(0);
			const normal = await waitForMovedRows(false);
			const before = await controls();
			const scrollAwayAndBack = async () => {
				await scrollListTo(PAGE_SIZE * COMPACT_ROW_HEIGHT);
				await waitUntil('other songs in view', async () => (await movedRows()).length === 0);
				await sleep(500);
				await scrollListTo(0);
			};

			await rename(songsFolder, movedFolder);
			await scrollAwayAndBack();

			const grey = await waitForMovedRows(true);
			assert.deepEqual(
				grey.map(({ y, height }) => ({ y, height })),
				normal.map(({ y, height }) => ({ y, height }))
			);
			assert.ok(grey.every(({ height }) => height === COMPACT_ROW_HEIGHT));
			assert.deepEqual(await controls(), before);

			await rename(movedFolder, songsFolder);
			await scrollAwayAndBack();
			const back = await waitForMovedRows(false);
			assert.deepEqual(
				back.map(({ y, height }) => ({ y, height })),
				normal.map(({ y, height }) => ({ y, height }))
			);
			await setCompact(false);
		});

		it('cuts a long title and a long artist off with an ellipsis each in a compact row, and the title keeps the larger part, also in the smallest window', async () => {
			const longFolder = path.join(app.dataDir, 'compact-long');
			await mkdir(longFolder);
			await writeFile(
				path.join(longFolder, 'Long.wav'),
				taggedSilentWav(SHORT_SONG_SECONDS, `Long title ${'T'.repeat(200)}`, 'A'.repeat(200))
			);
			const { total } = await page('', 0);
			await add([longFolder]);
			await waitUntil(
				'the song to be added',
				async () => (await imports()).length === 0 && (await page('', 0)).total === total + 1,
				30_000
			);
			const parts = () =>
				app.ui.executeScript<{ title: Place & Cut; artist: Place & Cut; row: Place } | null>(
					`const row = [...document.querySelectorAll(arguments[0])]
						.find((candidate) => candidate.textContent.trim().startsWith('Long title'));
					if (!row) return null;
					const measure = (element) => {
						const { x, y, width, height } = element.getBoundingClientRect();
						return { x, y, width, height, cut: element.scrollWidth > element.clientWidth };
					};
					const [title, artist] = row.querySelectorAll('button > span > span');
					return { row: measure(row), title: measure(title), artist: measure(artist) };`,
					SONGS
				);
			const inWindow = async (width: number) => {
				await saveLayout({
					...moduleWindow('library', 20, 1),
					width,
					height: 620,
					settingsJson: '{"compactView":true}'
				});
				await reloadPage();
				await waitUntil('the compact rows', async () => (await rowsInView()).count > 0);
				await scrollListTo(1_000_000);
				return waitUntil('the long song', parts);
			};

			for (const [width, leastArtist] of [
				[520, 40],
				[200, 15]
			]) {
				const { row, title, artist } = await inWindow(width);

				assert.equal(row.height, COMPACT_ROW_HEIGHT, `in a window of ${width}`);
				assert.ok(title.cut, `the title is cut off in a window of ${width}`);
				assert.ok(artist.cut, `the artist is cut off in a window of ${width}`);
				assert.ok(
					artist.width >= leastArtist,
					`the artist is ${artist.width} wide in a window of ${width}`
				);
				assert.ok(
					title.width > artist.width,
					`the title is ${title.width} and the artist ${artist.width} wide in a window of ${width}`
				);
				assert.ok(Math.abs(title.y + title.height / 2 - (artist.y + artist.height / 2)) <= 4);
			}
		});
	});
});
