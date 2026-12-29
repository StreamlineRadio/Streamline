import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, afterEach, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { dialogsArePlaced, dialogsOf } from './dialogs.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { silentWav } from './silent-wav.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
const NORMAL_WINDOW = { width: 1280, height: 800 };
/** The app has no smallest size of its own, so the last one is as small as a screen gets. */
const SMALL_WINDOWS = [
	{ width: 800, height: 560 },
	{ width: 480, height: 320 }
];

const WORKSPACE = 'main > div';
const DECK = '[data-window-id="deck-a"]';
const SONGS = '[data-window-id="library"] ul[aria-label="Songs"] li button';
const SEARCH = '[data-window-id="library"] input[type="search"]';
const ENCODER_DIALOG = dialogsOf('encoders');
const LIBRARY_DIALOG = dialogsOf('library');
const NAME = `${ENCODER_DIALOG} input`;
const HEADER = '[data-drag-handle]';
const MENU = '[role="menu"]';
const SONG_NAMES = ['Alpha', 'Bravo', 'Charlie', 'Delta'];

type Point = { x: number; y: number };
type Place = Point & { width: number; height: number };

const instance = (id: string, moduleId: string, place: Place, zIndex: number) => ({
	id,
	moduleId,
	title: '',
	...place,
	zIndex,
	minimized: false,
	settingsJson: '{}'
});

const WINDOWS = [
	instance('encoders', 'streamline.encoders', { x: 10, y: 10, width: 620, height: 680 }, 1),
	instance('library', 'streamline.library', { x: 640, y: 10, width: 620, height: 400 }, 2),
	instance('deck-a', 'streamline.deck', { x: 640, y: 420, width: 420, height: 260 }, 3)
];

const middle = ({ x, y, width, height }: Place): Point => ({ x: x + width / 2, y: y + height / 2 });

describe('a dialog of a module window, in the real app', () => {
	let app: RunningApp;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);

	const placeOf = (selector: string) =>
		run<Place>(
			`const { x, y, width, height } = document.querySelector(arguments[0]).getBoundingClientRect();
			return { x, y, width, height };`,
			selector
		);

	const isThere = (selector: string) =>
		run<boolean>(`return document.querySelector(arguments[0]) !== null;`, selector);

	/** Whether what matches the selector, or something in it, is what shows at the point. */
	const showsAt = (selector: string, { x, y }: Point) =>
		run<boolean>(
			`return document.elementFromPoint(arguments[1], arguments[2])?.closest(arguments[0]) != null;`,
			selector,
			x,
			y
		);

	const hasFocus = (selector: string) =>
		run<boolean>(`return document.activeElement?.closest(arguments[0]) != null;`, selector);

	const button = (scope: string, label: string) =>
		run<Place | null>(
			`const found = [...document.querySelectorAll(arguments[0] + ' button')].find(
				(candidate) => (candidate.title || candidate.textContent.trim()) === arguments[1]
			);
			if (!found) return null;
			const { x, y, width, height } = found.getBoundingClientRect();
			return { x, y, width, height };`,
			scope,
			label
		);

	const clickButton = async (scope: string, label: string) => {
		const place = await waitUntil(`${label} in ${scope}`, () => button(scope, label));
		await app.ui.clickAt(middle(place));
	};

	const waitForDialog = async (dialog: string) => {
		await waitUntil(dialog, () => isThere(`${dialog} button`));
		await dialogsArePlaced(app.ui);
	};

	const addEncoder = async () => {
		await clickButton('[data-window-id="encoders"]', 'Add encoder');
		await waitForDialog(ENCODER_DIALOG);
	};

	const openLibrarySettings = async () => {
		await clickButton('[data-window-id="library"]', 'Settings');
		await waitForDialog(LIBRARY_DIALOG);
	};

	/** Drags the dialog by its header until its top left corner is at `to`, or as near as it can be. */
	const dragTo = async (dialog: string, to: Point) => {
		const { x, y } = await placeOf(dialog);
		const from = { x: x + 60, y: y + 12 };
		await app.ui.drag(from, { x: from.x + to.x - x, y: from.y + to.y - y });
	};

	/**
	 * Every part of the windows, by its path in its window, and where it is. What an open dialog adds
	 * to its window does not count: the dimming, and an element without a box that holds its place.
	 */
	const windowParts = () =>
		run<Record<string, Place>>(
			`const found = {};
			const walk = (element, key) => {
				const { x, y, width, height } = element.getBoundingClientRect();
				found[key] = { x, y, width, height };
				[...element.children]
					.filter((child) => !child.matches('[data-dimmed], .contents:empty'))
					.forEach((child, index) => walk(child, key + '.' + index));
			};
			for (const section of document.querySelectorAll('[data-window-id]')) {
				walk(section, section.dataset.windowId);
			}
			return found;`
		);

	const dimmedWindows = () =>
		run<string[]>(
			`return [...document.querySelectorAll('[data-window-id]')]
				.filter((section) => section.querySelector('[data-dimmed]'))
				.map((section) => section.dataset.windowId);`
		);

	const selectedSongs = () =>
		run<string[]>(
			`return [...document.querySelectorAll(arguments[0] + '[aria-pressed="true"]')].map(
				(song) => song.textContent.trim()
			);`,
			SONGS
		);

	const deckIsPlaying = async () => {
		const entries = await app.inspect.call<unknown[]>('store_dump');
		const deck = entries.find((entry) => isRecord(entry) && entry.instance === 'deck-a');
		return isRecord(deck) && isRecord(deck.state) && deck.state.isPlaying === true;
	};

	const resizeApp = async ({ width, height }: { width: number; height: number }) => {
		await app.ui.resizeWindow(width, height);
		await waitUntil('the app to have its size', async () => {
			const inner = await run<{ width: number; height: number }>(
				`return { width: innerWidth, height: innerHeight };`
			);
			return Math.abs(inner.width - width) <= 80 && Math.abs(inner.height - height) <= 80;
		});
	};

	/** The parts of the dialog that do not show in full: outside the app, or under something else. */
	const partsOutOfView = (dialog: string) =>
		run<string[]>(
			`const dialog = document.querySelector(arguments[0]);
			const workspace = document.querySelector(arguments[1]).getBoundingClientRect();
			const parts = [
				['the title', dialog.querySelector('[data-drag-handle]')],
				...[...dialog.querySelectorAll('button')]
					.filter((button) => button.title === 'Close' || button.closest('.justify-end'))
					.map((button) => [button.title || button.textContent.trim(), button])
			];
			return parts
				.filter(([, part]) => {
					const { left, right, top, bottom } = part.getBoundingClientRect();
					return !(
						left >= workspace.left && right <= workspace.right &&
						top >= workspace.top && bottom <= workspace.bottom &&
						part.contains(document.elementFromPoint((left + right) / 2, (top + bottom) / 2))
					);
				})
				.map(([name]) => name);`,
			dialog,
			WORKSPACE
		);

	const rightClick = (at: Point) =>
		run(
			`document.elementFromPoint(arguments[0], arguments[1]).dispatchEvent(
				new MouseEvent('contextmenu', {
					bubbles: true, cancelable: true, view: window, button: 2,
					clientX: arguments[0], clientY: arguments[1]
				})
			);
			return null;`,
			at.x,
			at.y
		);

	const openMenu = async (at: Point) => {
		await rightClick(at);
		await waitUntil('the menu', () => isThere(MENU));
		return placeOf(MENU);
	};

	/** The points of the menu, its corners included, where something else shows. */
	const menuCoveredAt = () =>
		run<Point[]>(
			`const menu = document.querySelector(arguments[0]);
			const { left, top, width, height } = menu.getBoundingClientRect();
			return [0.03, 0.25, 0.5, 0.75, 0.97].flatMap((across) =>
				[0.03, 0.25, 0.5, 0.75, 0.97]
					.map((down) => ({ x: left + width * across, y: top + height * down }))
					.filter(({ x, y }) => !menu.contains(document.elementFromPoint(x, y)))
			);`,
			MENU
		);

	const closeMenu = async () => {
		await app.ui.press(KEYS.escape);
		await waitUntil('the menu to close', async () => !(await isThere(MENU)));
	};

	before(
		async () => {
			app = await startApp({
				environment: {
					STREAMLINE_AUDIO_BACKEND: 'null',
					DBUS_SESSION_BUS_ADDRESS: 'unix:path=/nonexistent'
				}
			});
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			await resizeApp(NORMAL_WINDOW);
			await app.inspect.call('rpc', {
				command: 'layout_save',
				args: {
					layout: {
						id: 'e2e',
						name: 'E2E',
						isActive: true,
						createdAt: 0,
						updatedAt: 0,
						instances: WINDOWS
					}
				}
			});
			await app.ui.reload();
			await ignoreFocusLossOfTheSystem(app);
			await waitUntil('the windows', () => isThere(SEARCH), SHELL_TIMEOUT_MS);
			const paths = SONG_NAMES.map((name) => path.join(app.dataDir, `${name}.wav`));
			for (const song of paths) await writeFile(song, silentWav(60));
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
			await waitUntil(
				'the songs',
				async () =>
					(await run<number>(`return document.querySelectorAll(arguments[0]).length;`, SONGS)) ===
					SONG_NAMES.length
			);
			await app.inspect.call('rpc', {
				command: 'deck_load_file',
				args: { deckId: 'deck-a', path: paths[0], playNow: false }
			});
			await waitUntil('the song in the deck', async () =>
				(
					await run<string>(`return document.querySelector(arguments[0]).textContent;`, DECK)
				).includes('Alpha')
			);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
	});

	afterEach(async () => {
		if (await isThere(MENU)) await closeMenu();
		for (const dialog of [ENCODER_DIALOG, LIBRARY_DIALOG]) {
			await run(
				`document.querySelector(arguments[0] + ' [title="Close"]')?.click(); return null;`,
				dialog
			);
			await waitUntil('the dialog to close', async () => !(await isThere(dialog)));
		}
	});

	it('opens over the middle of its window, dims only that one, and moves nothing', async () => {
		const parts = await windowParts();

		await addEncoder();

		const over = middle(await placeOf('[data-window-id="encoders"]'));
		const at = middle(await placeOf(ENCODER_DIALOG));
		assert.ok(Math.abs(at.x - over.x) <= 1, `across: ${at.x} over ${over.x}`);
		assert.ok(Math.abs(at.y - over.y) <= 1, `down: ${at.y} over ${over.y}`);
		assert.deepEqual(await dimmedWindows(), ['encoders']);
		assert.equal(await hasFocus(NAME), true);
		assert.deepEqual(await windowParts(), parts);

		await clickButton(ENCODER_DIALOG, 'Close');
		await waitUntil('the dialog to close', async () => !(await isThere(ENCODER_DIALOG)));
		assert.deepEqual(await dimmedWindows(), []);
		assert.deepEqual(await windowParts(), parts);
	});

	it('leaves the library, the deck and their keys to the user', async () => {
		await addEncoder();
		await app.ui.typeInFocused('Draft');
		const songs = await run<Point[]>(
			`return [...document.querySelectorAll(arguments[0])].map((song) => {
				const { x, y, height } = song.getBoundingClientRect();
				return { x: x + 40, y: y + height / 2 };
			});`,
			SONGS
		);

		await app.ui.clickAt(songs[0]);
		await waitUntil('the first song to be selected', async () =>
			(await selectedSongs()).join().includes('Alpha')
		);
		await app.ui.press(KEYS.down);
		await waitUntil('the second song to be selected', async () =>
			(await selectedSongs()).join().includes('Bravo')
		);
		await app.ui.press(KEYS.escape);
		await waitUntil('no song to be selected', async () => (await selectedSongs()).length === 0);
		assert.equal(await isThere(ENCODER_DIALOG), true, 'Escape in the library closed the dialog');

		await app.ui.click(SEARCH);
		await app.ui.typeInFocused('Char');
		await waitUntil(
			'the song that matches',
			async () =>
				(await run<number>(`return document.querySelectorAll(arguments[0]).length;`, SONGS)) === 1
		);
		await run(
			`const search = document.querySelector(arguments[0]);
			search.value = '';
			search.dispatchEvent(new Event('input', { bubbles: true }));
			return null;`,
			SEARCH
		);

		await clickButton(DECK, 'Play');
		await waitUntil('the deck to play', deckIsPlaying);
		await clickButton(DECK, 'Pause');
		await waitUntil('the deck to pause', async () => !(await deckIsPlaying()));

		assert.equal(
			await run<string>(`return document.querySelector(arguments[0]).value;`, NAME),
			'Draft'
		);
	});

	it('gets the focus when its dimmed window is pressed, and Escape then closes it', async () => {
		await addEncoder();
		await app.ui.click(SEARCH);
		assert.equal(await hasFocus(ENCODER_DIALOG), false);
		const { x, y } = await placeOf('[data-window-id="encoders"]');
		const onTheTitleBar = { x: x + 15, y: y + 16 };
		assert.equal(await showsAt('[data-dimmed]', onTheTitleBar), true);

		await app.ui.clickAt(onTheTitleBar);

		assert.equal(await hasFocus(ENCODER_DIALOG), true);
		await app.ui.press(KEYS.escape);
		await waitUntil('the dialog to close', async () => !(await isThere(ENCODER_DIALOG)));
		assert.equal(await hasFocus('[title="Add encoder"]'), true);
	});

	it('keeps its window from being moved or resized', async () => {
		await addEncoder();
		const before = await placeOf('[data-window-id="encoders"]');

		await app.ui.drag(
			{ x: before.x + 15, y: before.y + 16 },
			{ x: before.x + 160, y: before.y + 60 }
		);
		const besideTheDialog = before.y + before.height - 30;
		// The border is the outermost pixel, which is not a part of what is in the window.
		for (const fromTheEdge of [3, 1]) {
			const rightEdge = { x: before.x + before.width - fromTheEdge, y: besideTheDialog };
			assert.equal(await showsAt('[data-dimmed]', rightEdge), true, `${fromTheEdge} px`);
			await app.ui.drag(rightEdge, { x: rightEdge.x - 100, y: rightEdge.y });
		}

		assert.deepEqual(await placeOf('[data-window-id="encoders"]'), before);
		assert.equal(await hasFocus(ENCODER_DIALOG), true);
	});

	it('is dragged by its title, stays inside the workspace, and stays in front of a window that is pressed', async () => {
		await addEncoder();
		const workspace = await placeOf(WORKSPACE);
		const start = await placeOf(ENCODER_DIALOG);

		await dragTo(ENCODER_DIALOG, { x: start.x + 500, y: start.y + 20 });
		const dragged = await placeOf(ENCODER_DIALOG);
		assert.ok(Math.abs(dragged.x - (start.x + 500)) <= 2, `from ${start.x} to ${dragged.x}`);
		const overLibrary = { x: dragged.x + dragged.width / 2, y: dragged.y + 80 };
		const library = await placeOf('[data-window-id="library"]');
		// Below the songs: under the list is "Undo", which would take them out again.
		await app.ui.clickAt({ x: library.x + library.width - 40, y: library.y + library.height - 60 });
		assert.equal(await hasFocus(ENCODER_DIALOG), false);
		assert.equal(await showsAt(ENCODER_DIALOG, overLibrary), true);

		const { x, y, width } = await placeOf(`${ENCODER_DIALOG} ${HEADER}`);
		await app.ui.drag({ x: x + width - 80, y: y + 12 }, { x: workspace.x + 5, y: workspace.y + 2 });
		const inCorner = await placeOf(ENCODER_DIALOG);
		assert.deepEqual({ x: inCorner.x, y: inCorner.y }, { x: workspace.x, y: workspace.y });
	});

	it('is one of several, and the one that is pressed is in front', async () => {
		await addEncoder();
		await openLibrarySettings();
		const library = await placeOf(LIBRARY_DIALOG);
		await dragTo(ENCODER_DIALOG, { x: library.x - 200, y: library.y - 30 });
		assert.deepEqual((await dimmedWindows()).sort(), ['encoders', 'library']);
		const encoder = await placeOf(ENCODER_DIALOG);
		const inBoth = {
			x: Math.min(encoder.x + encoder.width, library.x + library.width) - 20,
			y: library.y + library.height / 2
		};
		assert.equal(await showsAt(ENCODER_DIALOG, inBoth), true);

		await app.ui.clickAt({ x: library.x + library.width - 60, y: library.y + 14 });
		assert.equal(await showsAt(LIBRARY_DIALOG, inBoth), true);
		assert.equal(await hasFocus(LIBRARY_DIALOG), true);

		await app.ui.press(KEYS.escape);
		await waitUntil('the settings to close', async () => !(await isThere(LIBRARY_DIALOG)));
		assert.deepEqual(await placeOf(ENCODER_DIALOG), encoder);
		assert.deepEqual(await dimmedWindows(), ['encoders']);
	});

	it('has a right-click menu of another window in front of it, in full, where the click was', async () => {
		await addEncoder();
		// Against the right side of the app, the dialog leaves the folders free and covers the songs.
		await dragTo(ENCODER_DIALOG, { x: 760, y: (await placeOf(ENCODER_DIALOG)).y });
		const folder = await placeOf('[data-window-id="library"] nav button');
		const click = { x: folder.x + 30, y: folder.y + folder.height / 2 };

		const menu = await openMenu(click);

		assert.deepEqual({ x: menu.x, y: menu.y }, click);
		const dialog = await placeOf(ENCODER_DIALOG);
		assert.ok(menu.x + menu.width > dialog.x + 20, JSON.stringify({ menu, dialog }));
		assert.deepEqual(await menuCoveredAt(), []);
		assert.equal(await hasFocus(MENU), true);
	});

	for (const size of [NORMAL_WINDOW, ...SMALL_WINDOWS]) {
		it(`keeps the right-click menu inside the app near its edge, at ${size.width} x ${size.height}`, async () => {
			await resizeApp(size);
			try {
				// Part of the library is out of a small app, so the click is on what shows of it.
				await app.inspect.call('rpc', {
					command: 'layout_update_instance',
					args: { instanceId: 'library', patch: { x: size.width - 500, y: 0 } }
				});
				await app.ui.reload();
				await ignoreFocusLossOfTheSystem(app);
				await waitUntil('the songs', () => isThere(SONGS), SHELL_TIMEOUT_MS);
				const inner = await run<{ width: number; height: number }>(
					`return { width: innerWidth, height: innerHeight };`
				);
				const song = await placeOf(SONGS);
				const click = {
					x: Math.min(song.x + song.width, inner.width) - 12,
					y: song.y + song.height / 2
				};

				const menu = await openMenu(click);

				const edges = JSON.stringify({ menu, inner });
				assert.ok(menu.x + menu.width <= inner.width && menu.x >= 0, edges);
				assert.ok(menu.y + menu.height <= inner.height && menu.y >= 0, edges);
				assert.ok(menu.x <= click.x, edges);
				assert.deepEqual(await menuCoveredAt(), []);
			} finally {
				if (await isThere(MENU)) await closeMenu();
				await app.inspect.call('rpc', {
					command: 'layout_update_instance',
					args: { instanceId: 'library', patch: { x: WINDOWS[1].x, y: WINDOWS[1].y } }
				});
				await resizeApp(NORMAL_WINDOW);
				await app.ui.reload();
				await ignoreFocusLossOfTheSystem(app);
				await waitUntil('the songs', () => isThere(SONGS), SHELL_TIMEOUT_MS);
			}
		});
	}

	for (const size of SMALL_WINDOWS) {
		it(`keeps its title and buttons in view when the app gets ${size.width} x ${size.height}, and goes back after it`, async () => {
			await addEncoder();
			await dragTo(ENCODER_DIALOG, { x: 700, y: 120 });
			const before = await placeOf(ENCODER_DIALOG);
			try {
				await resizeApp(size);
				await waitUntil(
					`every part in view: ${size.width}`,
					async () => (await partsOutOfView(ENCODER_DIALOG)).length === 0
				);
			} finally {
				await resizeApp(NORMAL_WINDOW);
			}
			await waitUntil('the dialog to go back', async () => {
				const { x, y } = await placeOf(ENCODER_DIALOG);
				return x === before.x && y === before.y;
			});
		});
	}

	it('is under the question of the app, and has the focus again after "Cancel"', async () => {
		await addEncoder();
		await app.inspect.call('set_on_air', { encoderId: 'main', onAir: true });
		try {
			await app.inspect.call('close_main_window');
			await waitUntil('the question', () => isThere('[data-modal]'));

			assert.equal(await showsAt('[data-modal]', middle(await placeOf(ENCODER_DIALOG))), true);
			assert.equal(await showsAt('[data-modal]', middle(await placeOf(DECK))), true);
			await app.ui.press(KEYS.escape);
			await waitUntil('the question to close', async () => !(await isThere('[data-modal]')));

			assert.equal(await hasFocus(NAME), true);
		} finally {
			await app.inspect.call('set_on_air', { encoderId: 'main', onAir: false });
		}
	});

	// Without a keychain, which the app is started without, saving a password asks a question.
	it('asks a second question over itself, and is dimmed and blocked until that is answered', async () => {
		const slots = '[data-dialog-of="encoders"]';
		const secondDialog = `${slots} ~ ${slots} [role="dialog"]`;
		await addEncoder();
		await app.ui.typeInFocused('Second');
		await app.ui.type(`${ENCODER_DIALOG} input[type="password"]`, 'hackme');
		await run(
			`const label = [...document.querySelectorAll(arguments[0] + ' label')].find(
				(candidate) => candidate.firstElementChild.firstElementChild?.textContent.trim() === 'Host'
			);
			label.querySelector('input').focus();
			return null;`,
			ENCODER_DIALOG
		);
		await app.ui.typeInFocused('127.0.0.1');
		const edit = await placeOf(ENCODER_DIALOG);

		await clickButton(ENCODER_DIALOG, 'Save');
		await waitForDialog(secondDialog);

		const question = await placeOf(secondDialog);
		const [at, over] = [middle(question), middle(edit)];
		assert.ok(Math.abs(at.x - over.x) <= 1 && Math.abs(at.y - over.y) <= 1);
		const beside = { x: edit.x + 12, y: edit.y + 12 };
		assert.equal(await showsAt('[data-dimmed]', beside), true);
		await app.ui.clickAt(beside);
		assert.equal(await hasFocus(secondDialog), true);

		await app.ui.press(KEYS.escape);
		await waitUntil('both to close', async () => !(await isThere(slots)));
		await waitUntil('the encoder', () => isThere('li[data-encoder-id]'));

		// The warning that the password was not stored lies over the songs.
		const warning = '[role="alert"]';
		await waitUntil('the warning', () => isThere(`${warning} button`));
		await run(`document.querySelector(arguments[0] + ' button').click(); return null;`, warning);
		await waitUntil('the warning to go', async () => !(await isThere(warning)));
	});

	// The last test: the driver never lets go of the right button, see `clickAt`.
	it('opens the menu of a song where the mouse is, with a real right click', async () => {
		const song = await placeOf(SONGS);
		const click = { x: Math.round(song.x + 120), y: Math.round(song.y + song.height / 2) };

		await app.ui.clickAt(click, { button: 2 });
		await waitUntil('the menu', () => isThere(MENU));

		const { x, y } = await placeOf(MENU);
		assert.deepEqual({ x, y }, click);
		assert.deepEqual(await menuCoveredAt(), []);
	});
});
