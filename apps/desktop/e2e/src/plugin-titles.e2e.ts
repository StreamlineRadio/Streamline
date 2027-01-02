import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, afterEach, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { dialogsArePlaced, dialogsOf } from './dialogs.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { COMPILE_TIMEOUT_MS } from './load-module.ts';
import { moduleScript, packBackgroundModule, packModule } from './module-package.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const PLAYER = 'com.example.player';
const OLD = 'com.example.old';
const LETTERS = 'test.letters';
const APP_SIZE = { width: 1280, height: 800 };
/** The app writes the layout half a second after its last change, and the test closes the app. */
const LAYOUT_SAVED_MS = 1_500;
/** Of the box that tells which plugin a window is of. */
const SHOWS_AFTER_MS = 2_000;
const LONG = 'Headphones of the presenter in the second studio. '.repeat(2).trim();
const CANT_LOAD = "This module can't be loaded.";

const TITLES = `title = { en = "Jingle player", nl = "Jinglespeler" }
windowName = { en = "Main", nl = "Hoofd" }`;
const AT_START = `
[[settings]]
key = "atStart"
label = "At the start"
type = "text"
maxLength = 100
default = ""
`;
const LETTER = 'name it after the first free: A B C';

/** Also in the smallest app. */
const BESIDE_THE_WINDOWS = { x: 4, y: 120 };

type Place = { x: number; y: number; width: number; height: number };

const moduleWindow = (id: string, moduleId: string, x: number, y: number, settings = {}) => ({
	id,
	moduleId,
	title: '',
	x,
	y,
	width: 300,
	height: 200,
	zIndex: 1,
	minimized: false,
	settingsJson: JSON.stringify(settings)
});
const WINDOWS = [
	moduleWindow('player', PLAYER, 16, 16),
	moduleWindow('other', PLAYER, 332, 16),
	moduleWindow('old', OLD, 648, 16),
	moduleWindow('first', LETTERS, 16, 232, { atStart: LETTER }),
	moduleWindow('second', LETTERS, 332, 232, { atStart: LETTER }),
	moduleWindow('hung', LETTERS, 648, 232, { atStart: 'never stop: ' }),
	moduleWindow('crashed', LETTERS, 16, 448, { atStart: 'read a file: /nowhere' })
];

const TITLE = 'button[data-drag-handle]';
const NAME_FIELD = 'input[aria-label="Window name"]';
/** Not the one in the status bar, which is always in the page while something is wrong. */
const BOX = '[data-window-id] [role="tooltip"]';
const ADD_WINDOW = '[data-testid="menu-modules-add-window"]';
const SUBMENU_ITEM = '[role="menu"][aria-label="Add new window"] button';
const DIALOG = '[data-modal] [role="dialog"]:not([inert])';
const inWindow = (id: string, selector: string) => `[data-window-id="${id}"] ${selector}`;

/** The first part of a title is of the author, and the second one of the plugin until the user gives a name. */
describe('the title of the window of a plugin', () => {
	let folder: string;
	let dataDir: string;
	let app: RunningApp;

	const file = (name: string) => path.join(folder, name);
	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);

	const title = (windowId: string) =>
		run<string>(
			`const section = document.querySelector(arguments[0]);
			const shown = section?.querySelector(arguments[1])?.textContent.trim();
			return shown === section?.getAttribute('aria-label') ? shown : 'the title bar says ' + shown;`,
			`[data-window-id="${windowId}"]`,
			TITLE
		);
	const titleIs = async (windowId: string, expected: string, timeoutMs?: number) => {
		let last = '';
		await waitUntil(
			`the title ${expected}`,
			async () => (last = await title(windowId)) === expected,
			timeoutMs
		).catch((err) => assert.equal(last, expected, String(err)));
	};

	const letters = async () => [await title('first'), await title('second')];

	/** Every window, and every button in a title bar. */
	const places = () =>
		run<Place[]>(
			`return [...document.querySelectorAll('[data-window-id], [data-window-id] header button, [role="menubar"]')]
				.map((element) => {
					const { x, y, width, height } = element.getBoundingClientRect();
					return { x, y, width, height };
				});`
		);
	const middleOf = async (selector: string) => {
		const { x, y, width, height } = await run<Place>(
			`const { x, y, width, height } = document.querySelector(arguments[0]).getBoundingClientRect();
			return { x, y, width, height };`,
			selector
		);
		return { x: x + width / 2, y: y + height / 2 };
	};

	/** The page of the player gives this to `hostApi.windowName.set`, and this is what it hears. */
	const giveName = async (name: unknown, windowId = 'player') => {
		await app.ui.switchToFrame(inWindow(windowId, 'iframe'));
		try {
			await run(
				`document.querySelector('input').value = arguments[0];
				document.querySelector('button').click();
				return null;`,
				JSON.stringify(name)
			);
			return await waitUntil('an answer', () => app.ui.text('output'));
		} finally {
			await app.ui.switchToFrame(null);
		}
	};
	const pageIsThere = (windowId: string) =>
		waitUntil(
			`the page of ${windowId}`,
			async () => {
				try {
					await app.ui.switchToFrame(inWindow(windowId, 'iframe'));
					return await run<boolean>(`return document.querySelector('output') !== null;`);
				} catch {
					return false;
				} finally {
					await app.ui.switchToFrame(null);
				}
			},
			COMPILE_TIMEOUT_MS
		);

	/** An empty name clears the field. */
	const rename = async (windowId: string, name: string) => {
		await app.ui.click(inWindow(windowId, TITLE));
		await app.ui.press(KEYS.enter);
		await waitUntil('the field', () =>
			run<boolean>(
				'return document.activeElement.matches(arguments[0]);',
				inWindow(windowId, NAME_FIELD)
			)
		);
		if (name) await app.ui.typeInFocused(name);
		else await app.ui.press(KEYS.backspace);
		await app.ui.press(KEYS.enter);
	};

	const box = () =>
		run<{ lines: string[]; place: Place; isOnTop: boolean } | null>(
			`const box = document.querySelector(arguments[0]);
			if (!box) return null;
			const { x, y, width, height } = box.getBoundingClientRect();
			return {
				lines: [...box.children].map((line) => line.textContent),
				place: { x, y, width, height },
				isOnTop: box.matches(':popover-open')
			};`,
			BOX
		);
	const boxComes = () => waitUntil('the box', box);

	/** Presses what shows this text. */
	const press = (label: string, selector: string) =>
		waitUntil(`${label} at ${selector}`, () =>
			run<boolean>(
				`const found = [...document.querySelectorAll(arguments[1])].findLast(
					(candidate) =>
						candidate.innerText.trim() === arguments[0] &&
						candidate.checkVisibility({ visibilityProperty: true })
				);
				found?.click();
				return !!found;`,
				label,
				selector
			)
		);
	const dialogSays = (text: string) =>
		waitUntil(
			`the window with "${text}"`,
			() =>
				run<boolean>(
					'return !!document.querySelector(arguments[0])?.innerText.includes(arguments[1]);',
					DIALOG,
					text
				),
			COMPILE_TIMEOUT_MS
		);

	/** Opens the package in the app, and answers its question. */
	const open = async (name: string, asks: string, answer: string, done: string) => {
		await app.inspect.call('drop_files', { paths: [file(name)], at: { x: 200, y: 200 } });
		await dialogSays(asks);
		// The button does nothing until the user can have seen the question.
		await sleep(700);
		await press(answer, `${DIALOG} button`);
		await dialogSays(done);
		await press('Close', `${DIALOG} button`);
		await waitUntil('the dialog to close', () =>
			run<boolean>('return document.querySelector(arguments[0]) === null;', DIALOG)
		);
	};

	const start = async (language = 'en', locale = 'en_US.UTF-8') => {
		app = await startApp({
			dataDir,
			environment: { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: language, LC_ALL: locale }
		});
		await waitUntil('the windows', () =>
			run<boolean>(`return document.querySelector('[data-window-id="crashed"]') !== null;`)
		);
		await app.ui.resizeWindow(APP_SIZE.width, APP_SIZE.height);
		await ignoreFocusLossOfTheSystem(app);
		await pageIsThere('player');
	};
	const startAgain = async (language?: string, locale?: string) => {
		await sleep(LAYOUT_SAVED_MS);
		await app.stop();
		await start(language, locale);
	};

	const startWithWindows = async () => {
		app = await startApp({
			dataDir,
			environment: { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: 'en' }
		});
		for (const name of ['player-1', 'old', 'letters']) {
			await open(
				`${name}.slplugin`,
				'Installing a plugin is at your own risk.',
				'Install',
				'The plugin is installed.'
			);
		}
		const layout = {
			id: 'e2e',
			name: 'E2E',
			isActive: true,
			createdAt: 0,
			updatedAt: 0,
			instances: WINDOWS
		};
		await app.inspect.call('rpc', { command: 'layout_save', args: { layout } });
		await startAgain();
	};

	before(
		async () => {
			folder = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-titles-'));
			dataDir = path.join(folder, 'data');
			const page = { 'index.js': moduleScript('naming') };
			const pack = (version: string) =>
				packModule(PLAYER, page, { name: 'Jingles of the studio', version, titles: TITLES });
			await writeFile(file('player-1.slplugin'), pack('1.0.0'));
			await writeFile(file('player-2.slplugin'), pack('2.0.0'));
			await writeFile(file('old.slplugin'), packModule(OLD, page, { name: 'An old one' }));
			await writeFile(
				file('letters.slplugin'),
				packBackgroundModule(
					LETTERS,
					'Letters of the alphabet',
					{ 'index.js': 'export function mount() {}' },
					{ settings: AT_START, titles: 'title = "Letters"' }
				)
			);
			await startWithWindows();
		},
		{ timeout: 240_000 }
	);

	afterEach(() => app.ui.movePointer(BESIDE_THE_WINDOWS, 0));

	after(async () => {
		await app?.stop();
		if (folder) await rm(folder, { recursive: true, force: true, maxRetries: 5 });
	});

	it('starts with the text of the author, and with the name of a plugin that has none', async () => {
		await titleIs('player', 'Jingle player: Main');
		await titleIs('other', 'Jingle player: Main');
		await titleIs('old', 'An old one');
	});

	it('has the letter that the logic picks while it starts, and only the first part when that hangs or crashes', async () => {
		// Which one starts first is not the same each time.
		await waitUntil(
			'the letters',
			async () => (await letters()).sort().join() === 'Letters: A,Letters: B',
			COMPILE_TIMEOUT_MS
		);
		await waitUntil(
			'both others to stop',
			() =>
				run<boolean>(
					`return arguments[0].every((id) =>
						/Letters of the alphabet|stopped|crashed|can't/.test(
							document.querySelector('[data-window-id="' + id + '"] [role="status"]')?.textContent ?? ''
						)
					);`,
					['hung', 'crashed']
				),
			30_000
		);
		await titleIs('hung', 'Letters');
		await titleIs('crashed', 'Letters');
	});

	it('follows the names that the page gives, and nothing moves for a long one', async () => {
		const before = await places();

		assert.equal(await giveName('Headphones'), 'named');
		await titleIs('player', 'Jingle player: Headphones');
		assert.equal(await giveName(`${LONG}\u202E`), 'named');
		await titleIs('player', `Jingle player: ${LONG}`);

		assert.deepEqual(await places(), before);
		await titleIs('other', 'Jingle player: Main');
	});

	it('stays as it is when the page gives something that is no text', async () => {
		await giveName('Headphones');
		for (const name of [42, null, { name: 'Speakers' }, ['Speakers']]) {
			assert.equal(await giveName(name), 'TypeError', JSON.stringify(name));
		}

		await titleIs('player', 'Jingle player: Headphones');
	});

	it('shows the name of the user until they empty it, also after an update and a restart', async () => {
		const lettersBefore = await letters();
		await giveName('Headphones');
		await rename('player', 'Studio 1');
		await titleIs('player', 'Jingle player: Studio 1');
		assert.equal(await giveName('Speakers'), 'named');

		await open(
			'player-2.slplugin',
			'update it to version 2.0.0?',
			'Update',
			'You have version 2.0.0 now.'
		);
		await titleIs('player', 'Jingle player: Studio 1');
		await startAgain();
		await titleIs('player', 'Jingle player: Studio 1');
		assert.deepEqual(await letters(), lettersBefore);

		await rename('player', '');

		await titleIs('player', 'Jingle player: Speakers');
	});

	it('is the same in the question about closing the window and in the menu that adds one', async () => {
		await giveName('Headphones');
		await app.ui.click(inWindow('player', 'button[title="Close window"]'));
		const dialog = dialogsOf('player');
		await waitUntil('the question', () =>
			run<boolean>('return document.querySelector(arguments[0]) !== null;', `${dialog} button`)
		);
		await dialogsArePlaced(app.ui);
		assert.match(
			await run<string>('return document.querySelector(arguments[0]).textContent;', dialog),
			/Jingle player: Headphones/
		);
		await app.ui.press(KEYS.escape);

		const openMenu = async () => {
			await app.ui.click('[data-testid="menu-modules"]');
			await app.ui.click(ADD_WINDOW);
			return waitUntil('the submenu', async () => {
				const items = await run<string[]>(
					'return [...document.querySelectorAll(arguments[0])].map((item) => item.textContent.trim());',
					SUBMENU_ITEM
				);
				return items.length > 0 && items;
			});
		};
		const items = await openMenu();
		for (const item of ['Jingle player', 'Letters', 'An old one']) assert.ok(items.includes(item));
		await app.ui.press(KEYS.escape);
		await app.ui.press(KEYS.escape);
	});

	it('never says that a page is missing while the window opens', async () => {
		const shown = () =>
			run<string[]>(
				`return [...document.querySelectorAll('section[data-window-id]')].map((section) => section.dataset.windowId);`
			);
		const before = await shown();
		await run(
			`window.said = [];
			new MutationObserver(() => {
				for (const status of document.querySelectorAll('[data-window-id] [role="status"]'))
					if (status.textContent.trim()) window.said.push(status.textContent.trim());
			}).observe(document.body, { childList: true, subtree: true, characterData: true });
			return null;`
		);
		await app.ui.click('[data-testid="menu-modules"]');
		await app.ui.click(ADD_WINDOW);
		await press('Jingle player', SUBMENU_ITEM);

		const added = await waitUntil('the new window', async () =>
			(await shown()).find((windowId) => !before.includes(windowId))
		);
		await pageIsThere(added);
		await titleIs(added, 'Jingle player: Main');

		const said = await run<string[]>('return window.said;');
		assert.ok(!said.includes(CANT_LOAD), said.join(', '));
		await run(
			`document.querySelector(arguments[0]).click(); return null;`,
			inWindow(added, 'button[title="Close window"]')
		);
		await press('Close window', `${dialogsOf(added)} button`);
	});

	it('tells which plugin it is of after 2 seconds of pointing, and nothing moves', async () => {
		await giveName('Headphones');
		await titleIs('player', 'Jingle player: Headphones');
		const before = await places();
		const at = await middleOf(inWindow('player', TITLE));

		await app.ui.withPointerAt(at, async () => {
			const pointsSince = Date.now();
			await sleep(SHOWS_AFTER_MS / 2);
			assert.equal(await box(), null);
			const { lines, isOnTop } = await boxComes();
			assert.ok(Date.now() - pointsSince >= SHOWS_AFTER_MS - 100);

			assert.deepEqual(lines, [
				'Plugin: \u2068Jingles of the studio\u2069',
				'Double-click or press Enter to rename'
			]);
			assert.ok(isOnTop);
			assert.deepEqual(await places(), before);
		});

		await app.ui.movePointer(BESIDE_THE_WINDOWS, 0);
		await waitUntil('the box to go', async () => (await box()) === null);
		assert.deepEqual(await places(), before);
	});

	it('shows all of a title that is cut off too, within the smallest app', async (test) => {
		await giveName(LONG);
		await titleIs('player', `Jingle player: ${LONG}`);
		await app.ui.resizeWindow(320, 240);
		test.after(() => app.ui.resizeWindow(APP_SIZE.width, APP_SIZE.height));
		await waitUntil('the small app', () =>
			run<boolean>('return innerWidth < arguments[0];', APP_SIZE.width)
		);
		await dialogsArePlaced(app.ui);

		await app.ui.withPointerAt(await middleOf(inWindow('player', TITLE)), async () => {
			const { lines, place } = await boxComes();

			assert.deepEqual(lines.slice(0, 2), [
				`Jingle player: ${LONG}`,
				'Plugin: \u2068Jingles of the studio\u2069'
			]);
			const page = await run<{ width: number; height: number }>(
				'return { width: innerWidth, height: innerHeight };'
			);
			assert.ok(place.x >= 0 && place.x + place.width <= page.width, JSON.stringify(place));
			assert.ok(place.y >= 0 && place.y + place.height <= page.height, JSON.stringify(place));
		});
	});

	it('is in the language of the app', async () => {
		await giveName('');

		await startAgain('nl', 'nl_NL.UTF-8');

		await titleIs('player', 'Jinglespeler: Hoofd');
		await app.ui.withPointerAt(await middleOf(inWindow('player', TITLE)), async () => {
			assert.equal((await boxComes()).lines[0], 'Plugin: \u2068Jingles of the studio\u2069');
		});
	});
});
