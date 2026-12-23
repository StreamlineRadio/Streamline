import assert from 'node:assert/strict';
import { chmod, mkdir, rm, stat, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { silentWav } from './silent-wav.ts';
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
/** The key code of Enter for WebDriver. */
const ENTER = '\uE007';

const moduleWindow = (moduleId: string, x: number, zIndex: number) => ({
	id: `${moduleId}-a`,
	moduleId,
	title: moduleId,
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
}

interface Page {
	items: Item[];
	total: number;
}

type Place = { x: number; y: number; width: number; height: number };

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
		app.inspect.call<Page>('rpc', { command: 'library_page', args: { text, offset } });

	const addUnhanded = (paths: string[], beforeEntryId: number | null = null) =>
		app.inspect.call('rpc', { command: 'library_add', args: { paths, beforeEntryId } });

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
	const MESSAGES = `${LIBRARY} [role="status"]`;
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
				messages: place(arguments[0] + ' [role="status"]'),
				status: place(arguments[0] + ' [data-library-status]')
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
		const dispatch = (event: { type: string; x: number; y: number }) =>
			app.ui.executeScript(
				`const { type, x, y } = arguments[0];
				const target = document.elementFromPoint(x, y) ?? document;
				target.dispatchEvent(new PointerEvent(type, {
					bubbles: true, cancelable: true, composed: true, view: window,
					pointerId: 7, pointerType: 'mouse', isPrimary: true,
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
		return async () => {
			await dispatch({ type: 'pointerup', ...to });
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

		await add([path.join(app.dataDir, 'Zebra.wav')]);

		await waitUntil('the message', async () =>
			(await texts(MESSAGES))[0]?.includes('already in the list')
		);
		assert.deepEqual(await places(), idle);
		await waitUntil('the message to close', async () => (await texts(MESSAGES))[0] === '', 12_000);
		assert.deepEqual(await places(), idle);
		assert.equal((await page('', 0)).total, 3);
	});

	it('keeps the controls in place when the deck refuses a song and the library says so', async () => {
		await app.ui.click('button[title="Play"]:enabled');
		await waitUntil('the deck to play', async () => (await deckState()).isPlaying === true);
		const before = await places();

		await doubleClickSong('Yesterday');

		await waitUntil('the refusal', async () =>
			(await texts(MESSAGES))[0]?.includes('Every deck is playing')
		);
		assert.deepEqual(await places(), before);
		assert.equal((await deckState()).isPlaying, true);

		const dismiss = `${LIBRARY} button[title="Dismiss"]`;
		await app.ui.executeScript(
			'document.querySelector(arguments[0]).focus(); return null;',
			dismiss
		);
		await app.ui.type(dismiss, ENTER);
		await waitUntil('the message to go', async () => (await texts(MESSAGES))[0] === '');
		assert.deepEqual(await places(), before);
	});

	it('closes the next message by itself, also after the button that had the focus went away', async () => {
		await add([path.join(app.dataDir, 'Zebra.wav')]);

		await waitUntil('the message', async () =>
			(await texts(MESSAGES))[0]?.includes('already in the list')
		);
		await waitUntil('the message to close', async () => (await texts(MESSAGES))[0] === '', 12_000);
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
				(await texts(`${MESSAGES} p`)).some((text) =>
					text.startsWith(`${named} and 2 more can't be read`)
				)
			);
			await waitUntil('the note about the songs', async () =>
				(await texts(MESSAGES))[0]?.includes('already in the list')
			);
			assert.equal((await texts(`${MESSAGES} p`)).length, 2);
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
					list: part('[data-library-list]'),
					messages: part('[role="status"]'),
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
		assert.deepEqual(await texts(`${STATUS} button`), []);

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

		await app.ui.clickAt(await rowMiddle((await firstTitles(1))[0]));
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

		await app.ui.clickAt(await rowMiddle((await firstTitles(1))[0]), { modifiers: ['shift'] });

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
			'Remove from the library',
			'Select all',
			'Sort all'
		]);
		assert.equal(await selectedRing(), inFocus);
		await clickText('[role="menuitem"]', 'Remove from the library');
		await waitUntil('the question', async () => (await texts('[role="dialog"]')).length > 0);
		assert.match((await texts('[role="dialog"]'))[0], /The files stay on your disk\./);
		assert.equal(await selectedRing(), inFocus);
		await clickText('[role="dialog"] button', 'Cancel');

		await waitUntil(
			'the question to go',
			async () => (await texts('[role="dialog"]')).length === 0
		);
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
});
