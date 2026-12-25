import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { dialogsArePlaced, dialogsOf } from './dialogs.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { silentWav } from './silent-wav.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
const SONG_SECONDS = 60;
/** The app writes the layout half a second after its last change, and the test closes the app. */
const LAYOUT_SAVED_MS = 1_500;
const DECK = 'streamline.deck';
const ENCODERS = 'streamline.encoders';
const LIBRARY = 'streamline.library';
const LOCAL_OUTPUT = 'streamline.local-output';
const MODULES = ['Deck', 'Encoders', 'Library', 'Local Output'];

const WORKSPACE = 'main > div';
const MODULES_TITLE = '[data-testid="menu-modules"]';
const VIEW_TITLE = '[data-testid="menu-view"]';
const ASK_ITEM = '[data-testid="menu-view-ask-before-closing-window"]';

/** Where a window is, from the top left corner of the workspace. */
type Place = { x: number; y: number; width: number; height: number };

const moduleWindow = (id: string, moduleId: string, place: Place, zIndex: number) => ({
	id,
	moduleId,
	title: '',
	...place,
	zIndex,
	minimized: false,
	settingsJson: '{}'
});

/** There is room for a Deck between the Library and the bottom, to the right of the Encoders. */
const WINDOWS = [
	moduleWindow('deck', DECK, { x: 16, y: 16, width: 480, height: 208 }, 1),
	moduleWindow('library', LIBRARY, { x: 512, y: 16, width: 472, height: 400 }, 2),
	moduleWindow('output', LOCAL_OUTPUT, { x: 16, y: 240, width: 480, height: 168 }, 3),
	moduleWindow('encoders', ENCODERS, { x: 16, y: 424, width: 480, height: 200 }, 4)
];
const FREE_SPOT = { x: 512, y: 432, width: 480, height: 208 };

const without = (windowId: string, windows: Record<string, Place>) =>
	Object.fromEntries(Object.entries(windows).filter(([id]) => id !== windowId));

describe('adding and closing module windows in the app', () => {
	let dataDir: string;
	let app: RunningApp;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);
	const rpc = <T>(command: string, args: object) => app.inspect.call<T>('rpc', { command, args });

	const places = () =>
		run<Record<string, Place>>(
			`const origin = document.querySelector(arguments[0]).getBoundingClientRect();
			return Object.fromEntries(
				[...document.querySelectorAll(arguments[0] + ' > section[data-window-id]')].map((section) => {
					const { x, y, width, height } = section.getBoundingClientRect();
					return [section.dataset.windowId, { x: x - origin.x, y: y - origin.y, width, height }];
				})
			);`,
			WORKSPACE
		);

	const windowsAre = (what: string, ...ids: string[]) =>
		waitUntil(what, async () => {
			const shown = Object.keys(await places()).sort();
			return JSON.stringify(shown) === JSON.stringify(ids.sort());
		});

	/** The id of the window that comes, while every window of `before` stays where it is. */
	const windowThatComes = async (before: Record<string, Place>) => {
		const added = await waitUntil('the new window', async () =>
			Object.keys(await places()).find((id) => !(id in before))
		);
		assert.deepEqual(without(added, await places()), before);
		return added;
	};

	const hasFocus = (selector: string) =>
		run<boolean>(`return document.activeElement?.closest(arguments[0]) != null;`, selector);

	const windowTitle = (id: string) =>
		run<string>(
			`return document.querySelector(arguments[0]).getAttribute('aria-label');`,
			`[data-window-id="${id}"]`
		);

	const menuItems = () =>
		run<string[]>(
			`return [...document.querySelectorAll('[role="menu"] [role="menuitem"]')]
				.map((item) => item.textContent.trim());`
		);

	const deckState = async (id: string): Promise<Record<string, unknown> | undefined> => {
		const entries = await app.inspect.call<unknown[]>('store_dump');
		const deck = entries.find(
			(entry) => isRecord(entry) && entry.interface === 'streamline:deck@1' && entry.instance === id
		);
		return isRecord(deck) && isRecord(deck.state) ? deck.state : undefined;
	};

	/** Whether this computer plays what the decks play, which the null backend counts too. */
	const playsHere = async () => {
		const { engine } = await app.inspect.call<{ engine: { outputEnabled: boolean } }>('stats');
		return engine.outputEnabled;
	};

	const clickClose = (id: string) =>
		app.ui.click(`[data-window-id="${id}"] button[title="Close window"]`);

	/** What the question of the window says: its red line, and whether it has the checkbox. */
	const question = async (id: string) => {
		await waitUntil('the question', () => hasFocus(`${dialogsOf(id)} button`));
		await dialogsArePlaced(app.ui);
		return run<{ text: string; warning: string; checkbox: boolean }>(
			`const dialog = document.querySelector(arguments[0]);
			const checkbox = dialog.querySelector('input[type="checkbox"]');
			return {
				text: dialog.innerText,
				warning: dialog.querySelector('[role="alert"]')?.textContent.trim() ?? '',
				checkbox: getComputedStyle(checkbox).visibility === 'visible'
			};`,
			dialogsOf(id)
		);
	};

	const answer = (id: string, label: string) =>
		run(
			`[...document.querySelectorAll(arguments[0] + ' button')]
				.find((button) => button.textContent.trim() === arguments[1])
				.click();
			return null;`,
			dialogsOf(id),
			label
		);

	const start = async () => {
		app = await startApp({
			dataDir,
			environment: { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: 'en' }
		});
		await waitUntil(
			'the menu bar',
			async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
			SHELL_TIMEOUT_MS
		);
		await app.ui.resizeWindow(1280, 800);
	};

	before(
		async () => {
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			await writeFile(path.join(dataDir, 'song.wav'), silentWav(SONG_SECONDS));
			await start();
			await rpc('layout_save', {
				layout: {
					id: 'e2e',
					name: 'E2E',
					isActive: true,
					createdAt: 0,
					updatedAt: 0,
					instances: WINDOWS
				}
			});
			await app.ui.reload();
			await windowsAre('every window', 'deck', 'library', 'output', 'encoders');
			await ignoreFocusLossOfTheSystem(app);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	it('adds a Deck from the menu with the keyboard, in the free spot, and closes it again', async () => {
		const before = await places();
		await app.ui.click(MODULES_TITLE);
		await waitUntil('the menu', () => hasFocus('[role="menu"] button'));
		assert.deepEqual(await menuItems(), MODULES);

		await app.ui.press(KEYS.enter);

		const added = await windowThatComes(before);
		assert.deepEqual((await places())[added], FREE_SPOT);
		await waitUntil('the focus in it', () => hasFocus(`[data-window-id="${added}"]`));
		assert.equal(await windowTitle(added), 'Deck: B');
		assert.equal((await deckState(added))?.currentSong, null);

		await clickClose(added);
		assert.match((await question(added)).text, /You can add a new one from the Modules menu/);
		await app.ui.press(KEYS.escape);
		await waitUntil('no question', async () => !(await hasFocus('[role="dialog"]')));
		assert.equal(Object.keys(await places()).length, WINDOWS.length + 1);

		await clickClose(added);
		assert.deepEqual((await question(added)).warning, '');
		await answer(added, 'Close window');
		await windowsAre('the new Deck to go', ...Object.keys(before));
		assert.deepEqual(await places(), before);
		await waitUntil('its deck to go', async () => (await deckState(added)) === undefined);
		assert.equal(await hasFocus('[data-window-id]'), false);
	});

	// The driver of WebKitGTK never lets go of the right button, so the page gets the event itself.
	it('has the same list on a right click on the empty background, and not in a window', async () => {
		const rightClick = (selector: string) =>
			run(
				`document.querySelector(arguments[0]).dispatchEvent(new MouseEvent('contextmenu', {
					bubbles: true, cancelable: true, clientX: 1100, clientY: 600
				}));
				return null;`,
				selector
			);
		await rightClick('[data-window-id="deck"]');
		assert.deepEqual(await menuItems(), []);

		await rightClick(WORKSPACE);
		await waitUntil('the menu', () => hasFocus('[role="menu"] button'));

		assert.deepEqual(await menuItems(), MODULES);
		await app.ui.press(KEYS.escape);
		await waitUntil('no menu', async () => (await menuItems()).length === 0);
	});

	it('resizes no window when a press on the menu or on the question is dragged over its edge', async () => {
		const before = await places();
		const origin = await run<{ x: number; y: number }>(
			`const { x, y } = document.querySelector(arguments[0]).getBoundingClientRect();
			return { x, y };`,
			WORKSPACE
		);

		await clickClose('deck');
		await question('deck');
		const dialog = await run<Place>(
			`const { x, y, width, height } =
				document.querySelector(arguments[0]).getBoundingClientRect();
			return { x, y, width, height };`,
			dialogsOf('deck')
		);
		const bottom = origin.y + before.deck.y + before.deck.height;
		const inQuestion = { x: dialog.x + 20, y: dialog.y + dialog.height - 6 };
		assert.ok(inQuestion.y > bottom, `the question ends at ${inQuestion.y}, above ${bottom}`);
		await app.ui.drag(inQuestion, { x: inQuestion.x, y: inQuestion.y + 60 });
		assert.deepEqual(await places(), before);
		await app.ui.press(KEYS.escape);
		await waitUntil('no question', async () => !(await hasFocus('[role="dialog"]')));

		// Between the Deck and the Library, so the menu lies over the left edge of the Library.
		const gap = { x: origin.x + before.library.x - 8, y: origin.y + before.library.y + 100 };
		await run(
			`document.querySelector(arguments[0]).dispatchEvent(new MouseEvent('contextmenu', {
				bubbles: true, cancelable: true, clientX: arguments[1], clientY: arguments[2]
			}));
			return null;`,
			WORKSPACE,
			gap.x,
			gap.y
		);
		await waitUntil('the menu', () => hasFocus('[role="menu"] button'));
		const onEdge = { x: origin.x + before.library.x + 2, y: gap.y + 20 };
		const pressed = await run<string | undefined>(
			`return document.elementFromPoint(arguments[0], arguments[1]).closest('[role]')?.role;`,
			onEdge.x,
			onEdge.y
		);
		assert.equal(pressed, 'menuitem');
		await app.ui.drag(onEdge, { x: onEdge.x - 60, y: onEdge.y });
		assert.deepEqual(await places(), before);
		await app.ui.press(KEYS.escape);
		await waitUntil('no menu', async () => (await menuItems()).length === 0);

		// To the other side, so the Library doesn't end up over the Deck.
		await app.ui.drag(onEdge, { x: onEdge.x + 60, y: onEdge.y });
		assert.ok(
			(await places()).library.width < before.library.width,
			'a drag there resizes the Library when no menu is over it'
		);
	});

	it('warns in red before it closes a Deck that plays, and stops only that one', async () => {
		const { x, y } = await run<{ x: number; y: number }>(
			`const { x, y } = document
				.querySelector('[data-window-id="deck"] [data-testid="deck-duration"]')
				.getBoundingClientRect();
			return { x, y };`
		);
		await app.inspect.call('drop_files', {
			paths: [path.join(dataDir, 'song.wav')],
			at: { x: x + 5, y: y + 5, shift: true }
		});
		await waitUntil('the deck to play', async () => (await deckState('deck'))?.isPlaying === true);
		const others = without('deck', await places());

		await clickClose('deck');
		const { warning, checkbox } = await question('deck');
		assert.equal(warning, 'This deck is playing. If you close the window, it stops at once.');
		assert.equal(checkbox, false);
		await answer('deck', 'Cancel');
		assert.equal((await deckState('deck'))?.isPlaying, true);

		await clickClose('deck');
		await question('deck');
		await answer('deck', 'Close window');

		await windowsAre('the Deck to go', 'library', 'output', 'encoders');
		assert.deepEqual(await places(), others);
		await waitUntil('its deck to go', async () => (await deckState('deck')) === undefined);
	});

	it('warns in red before it closes the last Local Output, whose sound stops here until there is one again', async () => {
		assert.equal(await playsHere(), true);
		await clickClose('output');
		const { warning, checkbox } = await question('output');
		assert.match(warning, /the sound on this computer stops\. The stream goes on\.$/);
		assert.equal(checkbox, false);
		await answer('output', 'Close window');
		await windowsAre('the Local Output to go', 'library', 'encoders');
		await waitUntil('silence here', async () => !(await playsHere()));

		const before = await places();
		await app.ui.click(MODULES_TITLE);
		await waitUntil('the menu', () => hasFocus('[role="menu"] button'));
		await app.ui.press(KEYS.end);
		await app.ui.press(KEYS.enter);

		const added = await windowThatComes(before);
		assert.equal(await windowTitle(added), 'Local Output');
		await waitUntil('sound here', playsHere);
	});

	it('says that the stream goes on without the Encoders, and stops asking when told to', async () => {
		await app.inspect.call('set_on_air', { encoderId: 'main', onAir: true });
		await waitUntil('on air', async () => (await app.ui.text('body')).includes('ON AIR'));
		const [output] = Object.keys(await places()).filter(
			(id) => !['library', 'encoders'].includes(id)
		);

		await clickClose('encoders');
		const { text, checkbox } = await question('encoders');
		assert.match(text, /You are on air\. The stream goes on without this window\./);
		assert.equal(checkbox, true);
		await app.ui.click(`${dialogsOf('encoders')} input[type="checkbox"]`);
		await answer('encoders', 'Close window');
		await windowsAre('the Encoders to go', 'library', output);
		assert.ok((await app.ui.text('body')).includes('ON AIR'));
		await app.inspect.call('set_on_air', { encoderId: 'main', onAir: false });

		await clickClose('library');
		await windowsAre('the Library to go without a question', output);

		await clickClose(output);
		assert.notEqual((await question(output)).warning, '');
		await answer(output, 'Cancel');
	});

	it('asks again once the setting is back on, and has the same windows after a restart', async () => {
		const isOn = () =>
			run<string | undefined>(
				`return document.querySelector(arguments[0])?.getAttribute('aria-checked');`,
				ASK_ITEM
			);
		await app.ui.click(VIEW_TITLE);
		await waitUntil('the setting to be off', async () => (await isOn()) === 'false');
		await app.ui.click(ASK_ITEM);
		await app.ui.click(VIEW_TITLE);
		await waitUntil('the setting to be on', async () => (await isOn()) === 'true');
		await app.ui.press(KEYS.escape);
		const before = await places();

		await sleep(LAYOUT_SAVED_MS);
		await app.stop();
		await start();

		await windowsAre('the window that was left', ...Object.keys(before));
		assert.deepEqual(await places(), before);
		assert.equal(await playsHere(), true);
	});
});
