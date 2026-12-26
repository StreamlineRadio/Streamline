import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, afterEach, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { dialogsArePlaced } from './dialogs.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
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
const PAGE_HEIGHT = 120;
const EMPTY_PAGE = 'export const mount = () => {};';

const DIALOG = '[role="dialog"]';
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
	moduleWindow('greedy', GREEDY, 830, 260)
];

describe('the settings of modules, in the real app', () => {
	let dataDir: string;
	let app: RunningApp;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);
	const rpc = <T>(command: string, args: object = {}) =>
		app.inspect.call<T>('rpc', { command, args });

	const load = async (moduleId: string, packed: Buffer) => {
		const file = path.join(dataDir, `${moduleId}.slplugin`);
		await writeFile(file, packed);
		await app.inspect.call('load_module', { path: file });
	};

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

	const start = async (language: string) => {
		app = await startApp({
			dataDir,
			environment: { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: language }
		});
		await waitUntil(
			'the menu bar',
			async () => (await app.ui.text('[role="menubar"]')).length > 0,
			SHELL_TIMEOUT_MS
		);
	};

	/** With the pages of their modules, and without a word on that. */
	const windowsAreThere = () =>
		waitUntil('the windows', () =>
			run<boolean>(
				`const windows = [...document.querySelectorAll('[data-window-id]')];
				return windows.length > 0 && windows.every((section) =>
					section.querySelector('iframe:not(.invisible)') &&
					!section.querySelector('[role="status"]').textContent.trim());`
			)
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
	const question = () =>
		run<boolean>(
			`return [...document.querySelectorAll(arguments[0])]
				.some((dialog) => dialog.textContent.includes('Not everything is saved'));`,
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
	const pressButton = async (name: string) => {
		const place = await run<Rect>(
			`const button = [...document.querySelectorAll(arguments[0] + ' button')]
				.find((candidate) => candidate.textContent.trim() === arguments[1]);
			const { x, y, width, height } = button.getBoundingClientRect();
			return { x, y, width, height };`,
			DIALOG,
			name
		);
		await app.ui.clickAt(middle(place));
	};

	const pageIsThere = () =>
		waitUntil('the page of the module', () => isThere(`${PAGE}:not(.invisible)`));
	const openSettings = async (windowId: string) => {
		await press(`[data-window-id="${windowId}"] button[title="Settings"]`);
		await waitUntil('the dialog', () => isThere(DIALOG));
		await dialogsArePlaced(app.ui);
	};
	const openLogger = async () => {
		await app.ui.click('[data-testid="menu-settings"]');
		await app.ui.click('[data-testid="menu-settings-background-modules"]');
		await waitUntil('its name', () =>
			isThere(`[data-testid="menu-settings-background-modules-${LOGGER}"]`)
		);
		await app.ui.click(`[data-testid="menu-settings-background-modules-${LOGGER}"]`);
		await waitUntil('the dialog', () => isThere(DIALOG));
		await dialogsArePlaced(app.ui);
	};
	const dialogIsGone = () => waitUntil('the dialog to close', async () => !(await isThere(DIALOG)));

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
			await app.ui.press(KEYS.ctrl, 'a');
			for (const key of color) await app.ui.press(key);
		});
	const inFocus = () =>
		run<string>(
			`const { tagName, title, textContent, outerHTML } = document.activeElement;
			return tagName === 'IFRAME' ? 'the page' : textContent.trim() || title || outerHTML;`
		);

	/** The control in the page that has the focus there. WebKitGTK doesn't always say it in the app. */
	const stopInPage = () =>
		inFrame(PAGE, () => run<string>('return document.activeElement.tagName;'));

	/** Every element of the app, with where it is. What is in a frame is of its module. */
	const measureApp = () =>
		run<Record<string, Rect>>(
			`const found = {};
			const walk = (element, path) => {
				const { x, y, width, height } = element.getBoundingClientRect();
				found[element.tagName.toLowerCase() + ' ' + path.join('.')] = { x, y, width, height };
				[...element.children].forEach((child, index) => walk(child, [...path, index]));
			};
			walk(document.body, []);
			return found;`
		);

	before(
		async () => {
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			await start('en');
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
			await showWindows();
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop({ keepData: true });
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	afterEach(async () => {
		if (!(await isThere(DIALOG))) return;
		await app.ui.reload();
		await ignoreFocusLossOfTheSystem(app);
		await windowsAreThere();
	});

	it('are the same for all windows of a singleton, whose dialog has no buttons for one window', async () => {
		await openSettings('singleton-a');
		assert.deepEqual(await buttons(), ['Close']);
		await app.ui.click(`${DIALOG} input[type="text"]`);
		await app.ui.press(KEYS.ctrl, 'a');
		for (const key of '25') await app.ui.press(key);

		await app.ui.press(KEYS.enter);

		await waitForSetting(SINGLETON, 'number', 25);
		assert.equal(await act(SINGLETON, 'settings changes'), '1');
		assert.deepEqual(await defaultsOf(SINGLETON), { number: 25 });
		assert.deepEqual(await ownSettings(), {});
		await app.ui.press(KEYS.escape);
		await dialogIsGone();
		await openSettings('singleton-b');
		assert.equal(
			await run<string>(
				`return document.querySelector(arguments[0] + ' input[type="text"]').value;`,
				DIALOG
			),
			'25'
		);
	});

	it('of one without a window open from the Settings menu, and reach its logic', async () => {
		const before = await measureApp();
		await openLogger();
		await pageIsThere();
		assert.deepEqual(await buttons(), ['Close']);

		await app.ui.press(KEYS.enter);
		await waitForSetting(LOGGER, 'titles', false);
		await typeColor('blue');
		await waitForSetting(LOGGER, 'color', 'blue');

		assert.deepEqual(await defaultsOf(LOGGER), { titles: false, color: 'blue' });
		await press(CLOSE);
		await dialogIsGone();
		assert.deepEqual(await measureApp(), before);
	});

	describe('with a part that the module draws', () => {
		it('has that part in the height it asked for, and saves what the user does there', async () => {
			await openSettings('painter-a');
			await pageIsThere();
			assert.equal((await placeOf(PAGE)).height, PAGE_HEIGHT);
			assert.deepEqual(await pageSays(), { titles: true, color: 'red' });

			await typeColor('blue');

			await waitForSetting('painter-a', 'color', 'blue');
			assert.deepEqual(await ownSettings(), { 'painter-a': '{"color":"blue"}' });
			assert.equal((await readIn('painter-b')).color, 'red');

			await press(`${DIALOG} label`);
			await waitUntil('the page to follow', async () => (await pageSays()).titles === false);

			await pressButton('Use for all windows');
			await waitForSetting('painter-b', 'color', 'blue');
			assert.deepEqual(await ownSettings(), {});
		});

		it('asks before it closes with a wrong entry in that part', async () => {
			await openSettings('painter-a');
			await pageIsThere();
			const { color } = await readIn('painter-a');
			await typeColor('green');
			const before = await measureApp();

			await pressButton('Make this the default');
			assert.equal(await inFocus(), 'the page');
			await app.ui.press(KEYS.escape);
			await waitUntil('the question', question);
			const withQuestion = await measureApp();
			for (const [part, place] of Object.entries(before)) {
				assert.deepEqual(withQuestion[part], place, `${part} moved`);
			}

			await pressButton('Keep editing');
			assert.equal(await question(), false);
			await press(CLOSE);
			await waitUntil('the question', question);
			await pressButton('Close anyway');
			await dialogIsGone();
			assert.equal((await readIn('painter-a')).color, color);
		});

		it('passes the keys on: Tab goes through that part, and Escape closes the dialog', async () => {
			await openSettings('painter-a');
			await pageIsThere();
			await inFrame(PAGE, () => app.ui.click('input'));

			await app.ui.press(KEYS.tab);
			assert.equal(await stopInPage(), 'BUTTON');
			await app.ui.press(KEYS.tab);
			assert.equal(await inFocus(), 'Make this the default');
			await app.ui.press(KEYS.shift, KEYS.tab);
			assert.equal(await inFocus(), 'the page');
			await app.ui.press(KEYS.shift, KEYS.tab);
			assert.equal(await stopInPage(), 'BUTTON');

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
			'a flood of saves': 'mostly refused',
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
		if (await isThere(DIALOG)) await pressButton('Close anyway');
		await dialogIsGone();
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
				await start('nl');
				await loadLogger();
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

		for (const [name, open, unitLines, hasButtons] of [
			['a window', () => press('[data-window-id="kinds"] button[title="Instellingen"]'), 1, true],
			['one without a window', openLogger, 0, false]
		] as const) {
			it(`of ${name} fit in the smallest app, and no word breaks`, async () => {
				await open();
				await waitUntil('the dialog', () => isThere(DIALOG));
				await resizeApp(SMALL_WINDOW);
				try {
					const small = await measureSmallDialog();
					assert.ok(small.room >= 120, `there is ${small.room} px for the settings`);
					assert.equal(small.scrolls, hasButtons, 'the buttons scroll along');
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
