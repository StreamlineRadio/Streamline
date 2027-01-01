import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, afterEach, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import {
	dialogsArePlaced,
	FOR_ALL_WINDOWS,
	FOR_NEW_WINDOWS,
	pressButtonIn,
	useAsDefault
} from './dialogs.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { loadWithSettings } from './load-module.ts';
import {
	moduleScript,
	packBackgroundModule,
	packModule,
	SETTINGS_OF_EVERY_KIND
} from './module-package.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
const NORMAL_WINDOW = { width: 1280, height: 800 };
const SMALL_WINDOW = { width: 320, height: 240 };
const PAINTER = 'test.painter';
const SINGLETON = 'test.singleton';
const LOGGER = 'test.logger';
const JUMPER = 'com.example.jumper';
const GREEDY = 'com.example.greedy';
const TAKER = 'com.example.taker';
const LATE = 'com.example.late';
const UNSAVED = 'com.example.unsaved';
const WAITING = 'com.example.waiting';
const SLOW = 'com.example.slow';
const LONG_NAME = 'test.long-name';
const PAGE_HEIGHT = 120;
const EMPTY_PAGE = 'export const mount = () => {};';
const PAGE_THAT_HANGS = 'export const mount = () => new Promise(() => {});';
/** It says what the user typed once the field hears of it, as most pages do. */
const PAGE_WITH_FIELD = `export const mount = (element, { settings }) => {
	element.innerHTML = '<input aria-label="Greeting" />';
	const input = element.querySelector('input');
	settings.follow(({ greeting }) => (input.value = greeting));
	input.addEventListener('change', async () => {
		await Promise.resolve();
		settings.save('greeting', input.value);
	});
};`;
/** The same, and it says that the field has something unsaved until the save of that is done. */
const PAGE_THAT_SAYS_UNSAVED = `export const mount = (element, { settings }) => {
	element.innerHTML = '<input aria-label="Greeting" />';
	const input = element.querySelector('input');
	settings.follow(({ greeting }) => (input.value = greeting));
	input.addEventListener('input', () => settings.setUnsaved(true));
	input.addEventListener('change', async () => {
		await settings.save('greeting', input.value);
		settings.setUnsaved(false);
	});
};`;
/** The app waits 10 seconds for such a page. */
const SLOW_TIMEOUT_MS = 20_000;

/** The list of plugins, which stays under the settings of one without a window. */
const LIST = '[role="dialog"]:has([data-control])';
const DIALOG = '[role="dialog"]:not(:has([data-control]))';
const PAGE = `${DIALOG} iframe`;
const CLOSE = `${DIALOG} button[title="Close"]`;

const PAINTER_SETTINGS = `
[[settings]]
key = "titles"
label = "Show titles"
type = "switch"
default = true

[[settings]]
key = "color"
label = "Color"
type = "choice"
choices = [{ value = "red", label = "Red" }, { value = "blue", label = "Blue" }]
default = "red"
form = false

[settingsPage]
height = ${PAGE_HEIGHT}
`;
const LATE_SETTINGS = `
[[settings]]
key = "greeting"
label = "Greeting"
type = "text"
maxLength = 20
default = "Hello"
form = false

[settingsPage]
height = ${PAGE_HEIGHT}
`;
const TAKER_SETTINGS = `
[[settings]]
key = "trap"
label = "Trap"
type = "switch"
default = true
form = false

[settingsPage]
height = ${PAGE_HEIGHT}
`;
const GREEDY_SETTINGS = `
[[settings]]
key = "greed"
label = "Greed"
type = "number"
minimum = 0
maximum = 10
step = 1
default = 1

[settingsPage]
height = ${PAGE_HEIGHT}
`;

interface Rect {
	x: number;
	y: number;
	width: number;
	height: number;
}

const moduleWindow = (id: string, moduleId: string, x: number, y: number) => ({
	id,
	moduleId,
	title: '',
	x,
	y,
	width: 400,
	height: 240,
	zIndex: 1,
	minimized: false,
	settingsJson: '{}'
});

const WINDOWS = [
	moduleWindow('painter-a', PAINTER, 10, 10),
	moduleWindow('painter-b', PAINTER, 420, 10),
	moduleWindow('singleton-a', SINGLETON, 10, 260),
	moduleWindow('singleton-b', SINGLETON, 420, 260),
	moduleWindow('jumper', JUMPER, 830, 10),
	moduleWindow('greedy', GREEDY, 830, 260),
	moduleWindow('taker', TAKER, 10, 510),
	moduleWindow('waiting', WAITING, 420, 510),
	moduleWindow('slow', SLOW, 830, 510),
	// Below the title bar of the one behind it.
	moduleWindow('late', LATE, 420, 550),
	moduleWindow('unsaved', UNSAVED, 10, 550)
];

describe('the settings of modules, in the real app', () => {
	let dataDir: string;
	let app: RunningApp;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);
	const rpc = <T>(command: string, args: object = {}) =>
		app.inspect.call<T>('rpc', { command, args });

	const load = (moduleId: string, packed: Buffer) => loadWithSettings(app, moduleId, packed);

	const loadLogger = () =>
		load(
			LOGGER,
			packBackgroundModule(
				LOGGER,
				'Logger',
				{ 'settings.js': moduleScript('color') },
				{ settings: PAINTER_SETTINGS }
			)
		);

	const start = async (language: string, locale: string) => {
		app = await startApp({
			dataDir,
			environment: { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: language, LC_ALL: locale }
		});
		await waitUntil(
			'the menu bar',
			async () => (await app.ui.text('[role="menubar"]')).length > 0,
			SHELL_TIMEOUT_MS
		);
		assert.equal(await run('return document.documentElement.lang;'), language);
	};

	/** Whether that is in each of them, other than in the one whose module can't run. */
	const everyWindowHas = (selector: string) =>
		run<boolean>(
			`const windows = [...document.querySelectorAll('[data-window-id]:not([data-window-id="waiting"])')];
			return windows.length > 0 &&
				windows.every((section) => section.querySelector(arguments[0]));`,
			selector
		);
	/** With the pages of their modules, and without a word on that. */
	const windowsAreThere = () =>
		waitUntil(
			'the pages in the windows',
			() => everyWindowHas('iframe:not(.invisible) ~ [role="status"]:empty'),
			SHELL_TIMEOUT_MS
		);

	const showWindows = async () => {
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
		await ignoreFocusLossOfTheSystem(app);
		await windowsAreThere();
	};

	/** What the logic behind an instance of the module says. */
	const act = (instanceId: string, what: string) =>
		rpc<string>('module_rpc', {
			windowId: instanceId,
			instanceId,
			interface: 'test:background@1',
			method: 'act',
			payload: { what, text: '' }
		});
	const readIn = async (instanceId: string) =>
		JSON.parse(await act(instanceId, 'settings')) as Record<string, unknown>;
	const waitForSetting = (instanceId: string, key: string, value: unknown) =>
		waitUntil(
			`${key} to be ${value} in ${instanceId}`,
			async () => (await readIn(instanceId))[key] === value
		);

	const ownSettings = async () => {
		const { instances } = await rpc<{ instances: { id: string; settingsJson: string }[] }>(
			'layout_active'
		);
		return Object.fromEntries(
			instances
				.map(({ id, settingsJson }) => [id, settingsJson])
				.filter(([, settingsJson]) => settingsJson !== '{}')
		);
	};
	const defaultsOf = async (moduleId: string) =>
		JSON.parse((await rpc<Record<string, string>>('window_defaults'))[moduleId] ?? '{}') as unknown;

	const isThere = (selector: string) =>
		run<boolean>(`return Boolean(document.querySelector(arguments[0]));`, selector);
	const buttons = () =>
		run<string[]>(
			`return [...document.querySelectorAll(arguments[0] + ' button')]
				.map((button) => button.textContent.trim() || button.title);`,
			DIALOG
		);
	const placeOf = (selector: string) =>
		run<Rect>(
			`const { x, y, width, height } = document.querySelector(arguments[0]).getBoundingClientRect();
			return { x, y, width, height };`,
			selector
		);
	const middle = ({ x, y, width, height }: Rect) => ({ x: x + width / 2, y: y + height / 2 });
	/** A real press of the mouse there, so whatever covers it gets it. */
	const press = async (selector: string) => app.ui.clickAt(middle(await placeOf(selector)));
	const pressButton = (name: string) => pressButtonIn(app.ui, DIALOG, name);

	const pageIsThere = () =>
		waitUntil('the page of the module', () => isThere(`${PAGE}:not(.invisible)`));
	const openSettings = async (windowId: string) => {
		await press(`[data-window-id="${windowId}"] button[title="Settings"]`);
		await waitUntil('the dialog', () => isThere(DIALOG));
		await dialogsArePlaced(app.ui);
	};
	const openList = async () => {
		await app.ui.click('[data-testid="menu-settings"]');
		await app.ui.click('[data-testid="menu-settings-plugins"]');
		await waitUntil('the list of plugins', () => isThere(LIST));
	};
	const openFromList = async (moduleId: string) => {
		await openList();
		await app.ui.click(`[data-control="settings ${moduleId}"] button`);
		await waitUntil('the dialog', () => isThere(DIALOG));
	};
	const openFromMenu = async (moduleId: string) => {
		const name = `[data-testid="menu-settings-background-modules-${moduleId}"]`;
		await app.ui.click('[data-testid="menu-settings"]');
		await app.ui.click('[data-testid="menu-settings-background-modules"]');
		await waitUntil('its name', () => isThere(name));
		const outside = await run<string[]>(
			`const menu = document.querySelector('[data-level="sub"]');
			const { left, right, top, bottom } = menu.getBoundingClientRect();
			return [
				left < 0 && 'left', right > window.innerWidth && 'right',
				top < 0 && 'top', bottom > window.innerHeight && 'bottom',
				menu.scrollWidth > menu.clientWidth && 'scrolls sideways'
			].filter(Boolean);`
		);
		assert.deepEqual(outside, [], 'where the names stick out of the window');
		await app.ui.click(name);
		await waitUntil('the dialog', () => isThere(DIALOG));
		await dialogsArePlaced(app.ui);
	};
	/** With the focus on the button that opened the settings. */
	const closeList = async (moduleId: string) => {
		const opener = `[data-control="settings ${moduleId}"] button`;
		// Not through `:focus`, which matches nothing while another window has the focus.
		await waitUntil('the list to be back', () =>
			run<boolean>('return document.activeElement.matches(arguments[0]);', opener)
		);
		await app.ui.press(KEYS.escape);
		await waitUntil('the list to close', async () => !(await isThere(LIST)));
	};
	const openLogger = async () => {
		await openFromList(LOGGER);
		await dialogsArePlaced(app.ui);
	};
	const dialogIsGone = () => waitUntil('the dialog to close', async () => !(await isThere(DIALOG)));
	const save = async () => {
		await pressButton('Save');
		await dialogIsGone();
	};

	/** Does something in the page of a frame, and goes back to that of the app, also when it fails. */
	const inFrame = async <T>(selector: string, action: () => Promise<T>) => {
		await app.ui.switchToFrame(selector);
		try {
			return await action();
		} finally {
			await app.ui.switchToFrame(null);
		}
	};
	const pageSays = () =>
		inFrame(PAGE, async () => JSON.parse(await app.ui.text('output')) as Record<string, unknown>);
	const typeColor = (color: string) =>
		inFrame(PAGE, async () => {
			await app.ui.click('input');
			await app.ui.typeOver(color);
		});
	const inFocus = () =>
		run<string>(
			`const { tagName, title, textContent, outerHTML } = document.activeElement;
			return tagName === 'IFRAME' ? 'the page' : textContent.trim() || title || outerHTML;`
		);

	/** The control in the page that has the focus there. WebKitGTK doesn't always say it in the app. */
	const stopInPage = () =>
		inFrame(PAGE, () => run<string>('return document.activeElement.tagName;'));

	/** The message on why the part of a module is missing: whole, and above its settings in the form. */
	const messageIsAboveForm = async () => {
		const { message, field, room } = await run<Record<'message' | 'field' | 'room', number>>(
			`const room = document.querySelector(arguments[0] + ' [role="group"]');
			const parts = [...room.querySelectorAll('[role="status"], [role="status"] *, button')]
				.filter((part) => !part.closest('ul'));
			return {
				message: Math.max(...parts.map((part) => part.getBoundingClientRect().bottom)),
				field: room.querySelector('ul label').getBoundingClientRect().top,
				room: room.getBoundingClientRect().bottom
			};`,
			DIALOG
		);
		assert.ok(
			message <= field,
			`the message ends at ${message}, the first setting starts at ${field}`
		);
		assert.ok(field < room, 'the first setting shows without scrolling');
	};

	/**
	 * Every element of the app, with where it is. What is in a frame is of its module, and what the
	 * status bar says changes by itself, as when this computer is busy.
	 */
	const measureApp = () =>
		run<Record<string, Rect>>(
			`const found = {};
			const walk = (element, path) => {
				const { x, y, width, height } = element.getBoundingClientRect();
				found[element.tagName.toLowerCase() + ' ' + path.join('.')] = { x, y, width, height };
				if (element.matches('[data-slot="status-bar"]')) return;
				[...element.children].forEach((child, index) => walk(child, [...path, index]));
			};
			walk(document.body, []);
			return found;`
		);

	before(
		async () => {
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			await start('en', 'en_US.UTF-8');
			const painter = { 'index.js': EMPTY_PAGE, 'settings.js': moduleScript('color') };
			await load(
				PAINTER,
				packBackgroundModule(PAINTER, 'Painter', painter, { settings: PAINTER_SETTINGS })
			);
			await load(
				SINGLETON,
				packBackgroundModule(
					SINGLETON,
					'Singleton',
					{ 'index.js': EMPTY_PAGE },
					{ isSingleton: true, settings: SETTINGS_OF_EVERY_KIND }
				)
			);
			await loadLogger();
			const jumping = moduleScript('jumping');
			await load(
				JUMPER,
				packModule(
					JUMPER,
					{ 'index.js': jumping, 'settings.js': jumping },
					{ settings: `[settingsPage]\nheight = ${PAGE_HEIGHT}\n` }
				)
			);
			await load(
				GREEDY,
				packModule(
					GREEDY,
					{ 'index.js': EMPTY_PAGE, 'settings.js': moduleScript('hostile-settings') },
					{ settings: GREEDY_SETTINGS }
				)
			);
			await load(
				TAKER,
				packModule(
					TAKER,
					{ 'index.js': EMPTY_PAGE, 'settings.js': moduleScript('focus-taker') },
					{ settings: TAKER_SETTINGS }
				)
			);
			for (const [moduleId, settingsPage] of [
				[LATE, PAGE_WITH_FIELD],
				[UNSAVED, PAGE_THAT_SAYS_UNSAVED]
			]) {
				const files = { 'index.js': EMPTY_PAGE, 'settings.js': settingsPage };
				await load(moduleId, packModule(moduleId, files, { settings: LATE_SETTINGS }));
			}
			await load(
				WAITING,
				packModule(
					WAITING,
					{ 'index.js': EMPTY_PAGE, 'settings.js': moduleScript('color') },
					{ controls: ['com.nobody:thing@1'], settings: PAINTER_SETTINGS }
				)
			);
			await load(
				SLOW,
				packModule(
					SLOW,
					{ 'index.js': EMPTY_PAGE, 'settings.js': PAGE_THAT_HANGS },
					{ settings: PAINTER_SETTINGS }
				)
			);
			await showWindows();
		},
		{ timeout: 240_000 }
	);

	after(async () => {
		await app?.stop({ keepData: true });
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	afterEach(async () => {
		if (!(await isThere('[role="dialog"]'))) return;
		await app.ui.reload();
		await ignoreFocusLossOfTheSystem(app);
		await waitUntil('the windows', () =>
			everyWindowHas('iframe:not(.invisible) ~ [role="status"]:empty, button:not([title])')
		);
	});

	it('are the same for all windows of a singleton, whose dialog has no "Use as default"', async () => {
		await openSettings('singleton-a');
		assert.deepEqual(await buttons(), ['Close', 'Cancel', 'Save']);
		await app.ui.click(`${DIALOG} input[type="text"]`);
		await app.ui.typeOver('25');
		await app.ui.press(KEYS.enter);
		await sleep(300);
		assert.equal((await readIn(SINGLETON)).number, 10);
		await save();

		await waitForSetting(SINGLETON, 'number', 25);
		assert.equal(await act(SINGLETON, 'settings changes'), '1');
		assert.deepEqual(await defaultsOf(SINGLETON), { number: 25 });
		assert.deepEqual(await ownSettings(), {});
		await openSettings('singleton-b');
		assert.equal(
			await run<string>(
				`return document.querySelector(arguments[0] + ' input[type="text"]').value;`,
				DIALOG
			),
			'25'
		);
	});

	it('of one without a window open from the list of plugins, and reach its logic with "Save"', async () => {
		const before = await measureApp();
		await openLogger();
		await pageIsThere();
		assert.deepEqual(await buttons(), ['Close', 'Cancel', 'Save']);

		await app.ui.press(KEYS.enter);
		await typeColor('blue');
		await waitUntil('the new values on the page', async () => {
			const { titles, color } = await pageSays();
			return titles === false && color === 'blue';
		});
		await sleep(300);
		assert.deepEqual(await readIn(LOGGER), { titles: true, color: 'red' });
		assert.deepEqual(await defaultsOf(LOGGER), {});
		await save();

		await waitForSetting(LOGGER, 'titles', false);
		await waitForSetting(LOGGER, 'color', 'blue');
		assert.equal(await act(LOGGER, 'settings changes'), '1', 'it hears of both at once');
		assert.deepEqual(await defaultsOf(LOGGER), { titles: false, color: 'blue' });
		await closeList(LOGGER);
		assert.deepEqual(await measureApp(), before);
	});

	it('of one without a window give the focus back to the list, and that to the menu', async () => {
		await openList();
		await dialogsArePlaced(app.ui);
		const under = await placeOf(LIST);
		await app.ui.click(`[data-control="settings ${LOGGER}"] button`);
		await waitUntil('the dialog', () => isThere(DIALOG));
		await dialogsArePlaced(app.ui);
		await pageIsThere();
		assert.ok(await isThere(`${LIST}[inert]`));
		assert.deepEqual(await placeOf(LIST), under);

		await app.ui.press(KEYS.escape);

		await dialogIsGone();
		assert.ok(await isThere(`${LIST}:not([inert])`));
		assert.deepEqual(await placeOf(LIST), under);
		await closeList(LOGGER);
		await waitUntil('the title of the menu', async () => (await inFocus()) === 'Settings');
		await app.ui.press(KEYS.enter);
		await waitUntil('the menu', () => isThere('[role="menu"]'));
		await app.ui.press(KEYS.escape);
	});

	it('of one without a window open from the Settings menu too, which gets the focus back', async () => {
		const before = await measureApp();
		await openFromMenu(LOGGER);
		await pageIsThere();
		assert.ok(!(await isThere(LIST)));

		await app.ui.press(KEYS.escape);

		await dialogIsGone();
		await waitUntil('the title of the menu', async () => (await inFocus()) === 'Settings');
		assert.deepEqual(await measureApp(), before);
	});

	describe('with a part that the module draws', () => {
		it('has that part in the height it asked for, which shows what the user does there, and saves it with "Save"', async () => {
			await openSettings('painter-a');
			await pageIsThere();
			assert.equal((await placeOf(PAGE)).height, PAGE_HEIGHT);
			assert.deepEqual(await pageSays(), { titles: true, color: 'red' });

			await typeColor('blue');
			await press(`${DIALOG} label`);
			await waitUntil('the page to follow', async () => (await pageSays()).titles === false);

			assert.equal((await pageSays()).color, 'blue');
			await sleep(300);
			assert.deepEqual(await readIn('painter-a'), { titles: true, color: 'red' });
			assert.deepEqual(await ownSettings(), {});
			await save();

			await waitForSetting('painter-a', 'color', 'blue');
			assert.equal(await act('painter-a', 'settings changes'), '1', 'it hears of both at once');
			assert.deepEqual(await ownSettings(), { 'painter-a': '{"color":"blue","titles":false}' });
			assert.deepEqual(await readIn('painter-b'), { titles: true, color: 'red' });
		});

		it('drops what the user did there with "Cancel", with the X and with Escape', async () => {
			for (const close of [
				() => pressButton('Cancel'),
				() => press(CLOSE),
				() => app.ui.press(KEYS.escape)
			]) {
				await openSettings('painter-a');
				await pageIsThere();
				assert.equal((await pageSays()).color, 'blue');
				await typeColor('red');
				await waitUntil('the new color', async () => (await pageSays()).color === 'red');

				await close();

				await dialogIsGone();
				await sleep(300);
				assert.equal((await readIn('painter-a')).color, 'blue');
			}
		});

		it('saves it and makes it the default of every window, with the dialog open', async () => {
			await openSettings('painter-a');
			await pageIsThere();
			await typeColor('red');
			await waitUntil('the new color', async () => (await pageSays()).color === 'red');
			await typeColor('blue');

			await useAsDefault(app.ui, DIALOG, FOR_ALL_WINDOWS);

			await waitUntil(
				'the line',
				async () => (await app.ui.text(DIALOG)).includes('Used for 2 windows') && isThere(PAGE)
			);
			await waitForSetting('painter-b', 'color', 'blue');
			assert.deepEqual(await ownSettings(), {});
			assert.deepEqual(await defaultsOf(PAINTER), { titles: false, color: 'blue' });
		});

		for (const [windowId, what] of [
			['late', ''],
			['unsaved', ', also when the page calls that unsaved until it is saved']
		]) {
			it(`saves the change of a field that the user is still in, with a press on "Save" right after it${what}`, async () => {
				for (const value of ['7', '8', '9', '10', '11', '12']) {
					await openSettings(windowId);
					await pageIsThere();
					await inFrame(PAGE, async () => {
						await app.ui.click('input');
						await app.ui.typeOver(value);
					});

					// Quicker than a mouse, so the page has no time of its own for it.
					await run(
						`[...document.querySelectorAll(arguments[0] + ' button')]
							.find((button) => button.textContent.trim() === 'Save').click();
						return null;`,
						DIALOG
					);

					await dialogIsGone();
					assert.deepEqual(await ownSettings(), { [windowId]: `{"greeting":"${value}"}` });
				}
				await rpc('layout_update_instance', {
					instanceId: windowId,
					patch: { settingsJson: '{}' }
				});
			});
		}

		it('is saved also when the dialog closes while the disk is slow', async () => {
			await openLogger();
			await pageIsThere();
			await app.inspect.call('stall_db_writer', { ms: 1500 });

			await typeColor('red');
			await typeColor('blue');
			await typeColor('red');
			await save();
			await closeList(LOGGER);

			await waitForSetting(LOGGER, 'color', 'red');
			assert.deepEqual(await defaultsOf(LOGGER), { titles: false, color: 'red' });
			await openLogger();
			await pageIsThere();
			await typeColor('blue');
			await save();
			await closeList(LOGGER);
			await waitForSetting(LOGGER, 'color', 'blue');
		});

		it('has a form in its place while the module waits for another one', async () => {
			await openSettings('waiting');

			await waitUntil('the form', () => isThere(`${DIALOG} select`));
			assert.match(await app.ui.text(DIALOG), /needs a module that offers com\.nobody:thing@1/);
			await messageIsAboveForm();
		});

		it('has a form below the message when it keeps loading, and that moves nothing', async () => {
			await openSettings('slow');
			const message = `${DIALOG} [role="status"] span`;
			await waitUntil('the message', () => isThere(message));
			const before = await measureApp();
			const place = await placeOf(message);

			await waitUntil('the form', () => isThere(`${DIALOG} select`), SLOW_TIMEOUT_MS);

			await messageIsAboveForm();
			assert.deepEqual(await placeOf(message), place);
			const now = await measureApp();
			for (const [part, was] of Object.entries(before)) {
				assert.deepEqual(now[part], was, `${part} moved`);
			}
			await app.ui.click(`${DIALOG} option[value="blue"]`);
			await save();
			assert.equal((await ownSettings()).slow, '{"color":"blue"}');
		});

		describe('of a module that crashed', () => {
			after(async () => {
				if (await isThere('[data-window-id="painter-a"] iframe')) return;
				await rpc('module_load_again', { windowId: 'painter-a' });
			});

			it('has a form in its place, and moves nothing', async () => {
				await openSettings('painter-a');
				await pageIsThere();
				const dialog = await placeOf(DIALOG);
				const buttonBelow = await placeOf(`${DIALOG} [data-scrolls-along] button`);

				await assert.rejects(act('painter-a', 'panic'));

				await waitUntil('the form', () => isThere(`${DIALOG} select`));
				await messageIsAboveForm();
				assert.deepEqual(await placeOf(DIALOG), dialog);
				assert.deepEqual(await placeOf(`${DIALOG} [data-scrolls-along] button`), buttonBelow);
			});

			it('has every control on the way of Tab, and its settings are saved', async () => {
				await openSettings('painter-a');
				const nameInFocus = async () =>
					(await run<boolean>(`return document.activeElement.tagName === 'SELECT';`))
						? 'the color'
						: inFocus();
				await waitUntil('the button', async () => (await buttons()).includes('Load again'));
				await run(`document.querySelector(arguments[0]).focus(); return null;`, `${DIALOG} input`);
				for (const stop of ['Load again', 'the color', 'Use as default']) {
					await app.ui.press(KEYS.tab);
					assert.equal(await nameInFocus(), stop);
				}
				for (const stop of ['the color', 'Load again']) {
					await app.ui.press(KEYS.shift, KEYS.tab);
					assert.equal(await nameInFocus(), stop);
				}

				await app.ui.click(`${DIALOG} option[value="red"]`);
				await pressButton('Load again');
				await pageIsThere();
				assert.equal(await isThere(`${DIALOG} select`), false);
				assert.equal((await pageSays()).color, 'red', 'the change is still there');
				await save();
				assert.equal((await ownSettings())['painter-a'], '{"color":"red"}');
			});
		});

		it('goes to a wrong entry in that part with "Save" and "Use as default", and drops it with Escape', async () => {
			await openSettings('painter-a');
			await pageIsThere();
			const { color } = await readIn('painter-a');
			const saved = await ownSettings();
			const defaults = await defaultsOf(PAINTER);
			await typeColor('green');

			for (const press of [
				() => pressButton('Save'),
				() => useAsDefault(app.ui, DIALOG, FOR_NEW_WINDOWS)
			]) {
				await press();
				await waitUntil('the focus on the page', async () => (await inFocus()) === 'the page');
				assert.equal(await isThere(DIALOG), true);
			}
			await sleep(300);
			assert.deepEqual(await ownSettings(), saved);
			assert.deepEqual(await defaultsOf(PAINTER), defaults);

			await app.ui.press(KEYS.escape);
			await dialogIsGone();
			assert.equal((await readIn('painter-a')).color, color);
		});

		/** From right after the page, with no stop on the page as a whole. */
		const goBackThroughPage = async () => {
			for (const stop of ['BUTTON', 'INPUT']) {
				await app.ui.press(KEYS.shift, KEYS.tab);
				assert.equal(await stopInPage(), stop);
			}
			await app.ui.press(KEYS.shift, KEYS.tab);
		};
		const roleInFocus = () =>
			run<string | null>(`return document.activeElement.getAttribute('role');`);

		it('passes the keys on: Tab goes through that part, and Escape closes the dialog', async () => {
			await openSettings('painter-a');
			await pageIsThere();
			await inFrame(PAGE, () => app.ui.click('input'));

			await app.ui.press(KEYS.tab);
			assert.equal(await stopInPage(), 'BUTTON');
			await app.ui.press(KEYS.tab);
			assert.equal(await inFocus(), 'Use as default');
			await goBackThroughPage();
			assert.equal(await roleInFocus(), 'switch');

			await inFrame(PAGE, () => app.ui.click('button'));
			await app.ui.press(KEYS.escape);
			await sleep(200);
			assert.equal(await isThere(DIALOG), true, 'the module had a use for that one');
			await app.ui.press(KEYS.escape);
			await dialogIsGone();
		});
	});

	for (const [place, frame, open] of [
		['its window', '[data-window-id="jumper"] iframe', false],
		['the settings dialog', PAGE, true]
	] as const) {
		it(`moves nothing of the app when parts of a module come, go and get longer in ${place}`, async () => {
			if (open) {
				await openSettings('jumper');
				await pageIsThere();
			}
			const before = await measureApp();

			for (const change of ['show', 'lengthen', 'hide', 'show', 'cover']) {
				await inFrame(frame, () =>
					run(`document.querySelector('.' + arguments[0]).click(); return null;`, change)
				);
				await dialogsArePlaced(app.ui);
				assert.deepEqual(await measureApp(), before, change);
			}

			// A dialog of the module that is larger than the screen still covers its frame only.
			if (open) {
				await press(CLOSE);
				await dialogIsGone();
			} else {
				await openSettings('jumper');
			}
		});
	}

	it('give a greedy module nothing more than its part, and the user can always close them', async () => {
		await run(
			`window.addEventListener('message', ({ data }) => {
				if (data.outcomes) window.outcomes = data.outcomes;
			});
			return null;`
		);
		const others = await run<Record<string, string>>(
			`return Object.fromEntries([...document.querySelectorAll('[data-window-id]')]
				.map((section) => [section.dataset.windowId, JSON.stringify(section.getBoundingClientRect())]));`
		);
		await openSettings('greedy');
		const dialog = await placeOf(DIALOG);

		const outcomes = await waitUntil('its attempts', () =>
			run<Record<string, string> | null>('return window.outcomes ?? null;')
		);

		assert.deepEqual(outcomes, {
			'its own setting': 'done',
			'a value that does not fit': 'wrongPayload',
			'a setting that it does not have': 'wrongPayload',
			'a setting of the app': 'wrongPayload',
			'a flood of saves': '0 refused',
			'a toast': 'unsupported',
			'a cover': 'unsupported',
			'the songs that are dragged': 'unsupported',
			'a drag of songs': 'unsupported',
			'a meter': 'unsupported'
		});
		assert.deepEqual(Object.keys((await defaultsOf(GREEDY)) as object), []);
		assert.equal(await rpc('settings_get', { key: 'ui.snapWindows' }), true);
		assert.equal((await app.ui.text('body')).includes('password'), false);
		assert.deepEqual(await placeOf(DIALOG), dialog);
		assert.equal((await placeOf(PAGE)).height, PAGE_HEIGHT);
		assert.deepEqual(
			await run<Record<string, string>>(
				`return Object.fromEntries([...document.querySelectorAll('[data-window-id]')]
					.map((section) => [section.dataset.windowId, JSON.stringify(section.getBoundingClientRect())]));`
			),
			others
		);

		await press(CLOSE);
		await dialogIsGone();
		assert.equal('greedy' in (await ownSettings()), false);
	});

	describe('with a module that wants the keyboard', () => {
		const pressInPage = (name: string) => inFrame(PAGE, () => app.ui.click(`.${name}`));
		/** The page takes it again and again, and has it for some milliseconds until the app is back. */
		const keepsFocus = async (stop: string) => {
			for (let look = 0; look < 5; look += 1) {
				await sleep(150);
				await waitUntil(`the focus on ${stop}`, async () => (await inFocus()) === stop, 200);
			}
		};

		it('start on none of the buttons, so Enter changes no default', async () => {
			await openSettings('taker');
			await pageIsThere();
			assert.notEqual(await inFocus(), 'Use as default');

			await app.ui.press(KEYS.enter);
			await sleep(200);
			assert.equal(await isThere('[role="menu"]'), false);
			assert.equal(await isThere(DIALOG), true);

			await app.ui.press(KEYS.tab);
			assert.equal(await inFocus(), 'the page');
		});

		it('leave the keyboard to the buttons and their menu', async () => {
			await openSettings('taker');
			await pageIsThere();
			await pressInPage('slowly');

			await press(`${DIALOG} header, ${DIALOG} [data-drag-handle]`);
			await run(
				`document.querySelector(arguments[0]).focus(); return null;`,
				`${DIALOG} [data-scrolls-along] button`
			);
			await keepsFocus('Use as default');
			await app.ui.press(KEYS.enter);
			await keepsFocus(FOR_NEW_WINDOWS);
		});

		it('close the part of one that goes on, and have its setting in the form', async () => {
			await openSettings('taker');
			await pageIsThere();
			await pressInPage('always');

			await press(`${DIALOG} header, ${DIALOG} [data-drag-handle]`);
			await run(
				`document.querySelector(arguments[0]).focus(); return null;`,
				`${DIALOG} [data-scrolls-along] button`
			);

			await waitUntil('its part to close', async () =>
				(await app.ui.text(DIALOG)).includes('kept taking the keyboard')
			);
			assert.equal(await isThere(PAGE), false);
			assert.equal(await inFocus(), 'Use as default');
			// The driver doesn't scroll to what already shows for a part.
			await run(
				`document.querySelector(arguments[0]).scrollIntoView(); return null;`,
				`${DIALOG} label`
			);
			await press(`${DIALOG} label`);
			await save();
			assert.equal((await ownSettings()).taker, '{"trap":false}');
		});
	});

	it('come from a module whose name shows as it is', async () => {
		for (const name of ['Log\\u202eger', 'Log\\nger', 'Log\\u200bger', 'x'.repeat(101)]) {
			await assert.rejects(
				load(LONG_NAME, packBackgroundModule(LONG_NAME, name, {}, { settings: PAINTER_SETTINGS })),
				JSON.stringify(name)
			);
		}
	});

	describe('after a restart, in Dutch', () => {
		const KINDS = 'com.example.kinds';

		const resizeApp = async ({ width, height }: { width: number; height: number }) => {
			await app.ui.resizeWindow(width, height);
			await waitUntil('the new size', () =>
				run<boolean>(
					`return window.innerWidth === arguments[0] && window.innerHeight === arguments[1];`,
					width,
					height
				)
			);
			await dialogsArePlaced(app.ui);
		};

		/** The part of the dialog under its header, what is in it, and how many lines the unit takes. */
		const measureSmallDialog = () =>
			run<{ room: number; scrolls: boolean; tooWide: boolean; unitLines: number }>(
				`const dialog = document.querySelector(arguments[0]);
				const header = dialog.querySelector('button').closest('div').getBoundingClientRect();
				const unit = [...dialog.querySelectorAll('span')]
					.find(({ textContent }) => textContent.trim() === 'seconden');
				const text = document.createRange();
				if (unit) text.selectNodeContents(unit);
				return {
					room: dialog.getBoundingClientRect().bottom - header.bottom,
					scrolls: dialog.scrollHeight > dialog.clientHeight,
					tooWide: dialog.scrollWidth > dialog.clientWidth,
					unitLines: unit ? text.getClientRects().length : 0
				};`,
				DIALOG
			);

		/** Goes through the dialog with Tab, and gives what it finds that the user would not see. */
		const hiddenStops = async () => {
			const hidden: string[] = [];
			const stops = await run<number>(
				`return document.querySelectorAll(arguments[0] + ' :is(input, select, button)').length;`,
				DIALOG
			);
			for (const keys of [[KEYS.tab], [KEYS.shift, KEYS.tab]]) {
				for (let stop = 0; stop < stops; stop += 1) {
					await app.ui.press(...keys);
					await dialogsArePlaced(app.ui);
					const found = await run<string | null>(
						`const focused = document.activeElement;
						const control = focused.closest('label') ?? focused;
						const { x, y, width, height } = control.getBoundingClientRect();
						const there = document.elementFromPoint(x + width / 2, y + height / 2);
						return control.contains(there) ? null : focused.tagName + ' ' + (control.textContent.trim() || focused.title) + ' at ' + y;`
					);
					if (found !== null) hidden.push(found);
				}
			}
			return hidden;
		};

		before(
			async () => {
				await app.stop({ keepData: true });
				await start('nl', 'nl_NL.UTF-8');
				await loadLogger();
				await load(
					LONG_NAME,
					packBackgroundModule(LONG_NAME, 'W'.repeat(100), {}, { settings: SETTINGS_OF_EVERY_KIND })
				);
				await load(
					KINDS,
					packModule(KINDS, { 'index.js': EMPTY_PAGE }, { settings: SETTINGS_OF_EVERY_KIND })
				);
				const instances = [moduleWindow('kinds', KINDS, 10, 10)];
				await rpc('layout_save', {
					layout: { id: 'e2e', name: 'E2E', isActive: true, createdAt: 0, updatedAt: 0, instances }
				});
				await app.ui.reload();
				await ignoreFocusLossOfTheSystem(app);
				await waitUntil('the gear', () => isThere('[title="Instellingen"]'));
			},
			{ timeout: 120_000 }
		);

		it('are still there for the logic', async () => {
			await waitForSetting(LOGGER, 'color', 'blue');
			assert.equal((await readIn(LOGGER)).titles, false);
		});

		it('open from the list and the menu in the smallest app, also of a module with the longest name', async () => {
			const heightOfHeader = async () =>
				(await placeOf(`${DIALOG} button[title="Sluiten"]`)).y - (await placeOf(DIALOG)).y;
			await resizeApp(SMALL_WINDOW);
			try {
				await openFromList(LOGGER);
				const height = await heightOfHeader();
				await app.ui.press(KEYS.escape);
				await dialogIsGone();
				await closeList(LOGGER);

				await openFromList(LONG_NAME);

				assert.equal(await heightOfHeader(), height);
				const { tooWide } = await measureSmallDialog();
				assert.equal(tooWide, false);
				await app.ui.press(KEYS.escape);
				await dialogIsGone();
				await closeList(LONG_NAME);

				for (const moduleId of [LOGGER, LONG_NAME]) {
					await openFromMenu(moduleId);
					await app.ui.press(KEYS.escape);
					await dialogIsGone();
				}
			} finally {
				await resizeApp(NORMAL_WINDOW);
			}
		});

		for (const [name, open, unitLines] of [
			['a window', () => press('[data-window-id="kinds"] button[title="Instellingen"]'), 1],
			['one without a window', openLogger, 0]
		] as const) {
			it(`of ${name} fit in the smallest app, and no word breaks`, async () => {
				await open();
				await waitUntil('the dialog', () => isThere(DIALOG));
				await resizeApp(SMALL_WINDOW);
				try {
					const small = await measureSmallDialog();
					assert.ok(small.room >= 120, `there is ${small.room} px for the settings`);
					assert.equal(small.scrolls, true, 'the buttons scroll along');
					assert.deepEqual(
						{ tooWide: small.tooWide, unitLines: small.unitLines },
						{ tooWide: false, unitLines }
					);
					assert.deepEqual(await hiddenStops(), []);
				} finally {
					await resizeApp(NORMAL_WINDOW);
				}
			});
		}
	});
});
