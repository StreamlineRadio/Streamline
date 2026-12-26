import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, afterEach, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { dialogsArePlaced, dialogsOf } from './dialogs.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { packBackgroundModule, SETTINGS_OF_EVERY_KIND } from './module-package.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
const ENVIRONMENT = { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: 'en' };
const TEST_MODULE = 'test.settings';
const NORMAL_WINDOW = { width: 1280, height: 800 };
const SMALL_WINDOW = { width: 320, height: 240 };
const NUMBER_ERROR = 'Enter a number from 0 to 60, in steps of 0.5.';
const THOUSANDS_ERROR = 'Type the number without a thousands sign: 1000, not 1,000.';
const TEXT_ERROR = 'Use at most 20 characters.';

const BACKSPACE = '\uE003';

const SECTION_A = 'section[data-window-id="settings-a"]';
const DIALOG = dialogsOf('settings-a');

const testWindow = (id: string, title: string, x: number) => ({
	id,
	moduleId: TEST_MODULE,
	title,
	x,
	y: 20,
	width: 420,
	height: 260,
	zIndex: 1,
	minimized: false,
	settingsJson: '{}'
});

type Rect = { x: number; y: number; width: number; height: number };

describe('the numbers, choices and texts of the settings dialog, in the real app', () => {
	let app: RunningApp;

	const rpc = <T>(command: string, args: object = {}) =>
		app.inspect.call<T>('rpc', { command, args });
	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);

	const settingsOfWindows = async () => {
		const layout = await rpc<unknown>('layout_active');
		assert.ok(isRecord(layout) && Array.isArray(layout.instances));
		return Object.fromEntries(
			layout.instances
				.filter(isRecord)
				.map(({ id, settingsJson }) => [
					String(id),
					JSON.parse(String(settingsJson)) as Record<string, unknown>
				])
		);
	};

	/** The settings as the logic of the module reads them in this window. */
	const readIn = async (windowId: string) =>
		JSON.parse(
			await rpc<string>('module_rpc', {
				windowId,
				instanceId: windowId,
				interface: 'test:background@1',
				method: 'act',
				payload: { what: 'settings', text: '' }
			})
		) as Record<string, unknown>;

	const waitForSetting = (windowId: string, key: string, value: unknown) =>
		waitUntil(
			`${key} to be ${value} in ${windowId}`,
			async () => (await readIn(windowId))[key] === value,
			SHELL_TIMEOUT_MS
		);

	/** The control of the dialog with this label, and what a screen reader says about it. */
	const control = (label: string) =>
		run<{ value: string; focused: boolean; invalid: boolean; description: string }>(
			`const control = [...document.querySelectorAll(arguments[0] + ' label')]
				.find((label) => label.textContent.trim() === arguments[1]).control;
			return {
				value: control.type === 'checkbox' ? String(control.checked) : control.value,
				focused: document.activeElement === control,
				invalid: control.getAttribute('aria-invalid') === 'true',
				description: (control.getAttribute('aria-describedby') ?? '').split(' ').filter(Boolean)
					.map((id) => document.getElementById(id).textContent.trim()).join(' ')
			};`,
			DIALOG,
			label
		);

	const focus = (label: string) =>
		run<null>(
			`[...document.querySelectorAll(arguments[0] + ' label')]
				.find((label) => label.textContent.trim() === arguments[1]).control.focus();
			return null;`,
			DIALOG,
			label
		);

	/** Types over what the field in focus holds, key by key, as a user does. */
	const typeOver = async (text: string) => {
		await app.ui.press(KEYS.ctrl, 'a');
		for (const key of text) await app.ui.press(key);
	};

	/** Every part of the dialog by its path in it, and where it is. */
	const measureDialog = () =>
		run<Record<string, Rect>>(
			`const found = {};
			const walk = (element, path) => {
				const { x, y, width, height } = element.getBoundingClientRect();
				found[element.tagName.toLowerCase() + ' ' + path.join('.')] = { x, y, width, height };
				if (element.tagName !== 'SELECT') {
					[...element.children].forEach((child, index) => walk(child, [...path, index]));
				}
			};
			walk(document.querySelector(arguments[0]), []);
			return found;`,
			DIALOG
		);

	const hasDialog = () =>
		run<boolean>(`return Boolean(document.querySelector(arguments[0]));`, DIALOG);

	const openDialog = async () => {
		await waitUntil('the gear', () =>
			run<boolean>(
				`return Boolean(document.querySelector(arguments[0]));`,
				`${SECTION_A} button[title="Settings"]`
			)
		);
		await app.ui.click(`${SECTION_A} button[title="Settings"]`);
		await waitUntil('the dialog', hasDialog);
		await dialogsArePlaced(app.ui);
	};

	const closeDialog = async () => {
		await app.ui.press(KEYS.escape);
		await waitUntil('the dialog to close', async () => !(await hasDialog()));
	};

	/** A click of the mouse, which takes the focus from a field first, as for a user. */
	const clickButton = async (name: string) => {
		const at = await run<{ x: number; y: number }>(
			`const button = [...document.querySelectorAll(arguments[0] + ' button')]
				.find((button) => button.textContent.trim() === arguments[1]);
			button.scrollIntoView({ block: 'nearest' });
			const { x, y, width, height } = button.getBoundingClientRect();
			return { x: x + width / 2, y: y + height / 2 };`,
			DIALOG,
			name
		);
		await app.ui.clickAt(at);
	};

	const resizeApp = async ({ width, height }: { width: number; height: number }) => {
		await app.ui.resizeWindow(width, height);
		await waitUntil(
			`the window to be ${width} by ${height}`,
			async () =>
				await run<boolean>(
					`return window.innerWidth === arguments[0] && window.innerHeight === arguments[1];`,
					width,
					height
				)
		);
		await dialogsArePlaced(app.ui);
	};

	before(
		async () => {
			app = await startApp({ environment: ENVIRONMENT });
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			const file = path.join(app.dataDir, 'settings.slplugin');
			const ui = { 'index.js': 'export const mount = () => {};' };
			const settings = SETTINGS_OF_EVERY_KIND;
			await writeFile(file, packBackgroundModule(TEST_MODULE, 'Settings', ui, { settings }));
			await app.inspect.call('load_module', { path: file });
			await rpc('layout_save', {
				layout: {
					id: 'e2e',
					name: 'E2E',
					isActive: true,
					createdAt: 0,
					updatedAt: 0,
					instances: [testWindow('settings-a', 'A', 20), testWindow('settings-b', 'B', 480)]
				}
			});
			await app.ui.reload();
			await ignoreFocusLossOfTheSystem(app);
			await waitForSetting('settings-b', 'number', 10);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app.stop();
	});

	afterEach(async () => {
		if (await hasDialog()) await closeDialog();
	});

	it('shows every kind with its standard value, its unit and its label, and starts on the first', async () => {
		await openDialog();

		assert.deepEqual(await control('A switch'), {
			value: 'false',
			focused: true,
			invalid: false,
			description: ''
		});
		assert.deepEqual(await control('A number'), {
			value: '10',
			focused: false,
			invalid: false,
			description: 'seconds'
		});
		assert.equal((await control('A choice')).value, 'first');
		assert.equal((await control('A text')).value, 'Hello');
	});

	for (const [size, windowSize] of [
		['its usual size', NORMAL_WINDOW],
		['a small size', SMALL_WINDOW]
	] as const) {
		it(`shows what is wrong at the field and moves nothing, with the app at ${size}`, async () => {
			await openDialog();
			await resizeApp(windowSize);
			try {
				for (const [label, wrong, error, description] of [
					['A number', '99', NUMBER_ERROR, `seconds ${NUMBER_ERROR}`],
					['A number', '1,000', THOUSANDS_ERROR, `seconds ${THOUSANDS_ERROR}`],
					['A text', 'x'.repeat(21), TEXT_ERROR, TEXT_ERROR]
				]) {
					await focus(label);
					await typeOver(wrong);
					const before = await measureDialog();

					await app.ui.press(KEYS.enter);

					await waitUntil(error, async () => (await control(label)).invalid);
					assert.deepEqual(await control(label), {
						value: wrong,
						focused: true,
						invalid: true,
						description
					});
					assert.deepEqual(await measureDialog(), before);
				}
				assert.equal(
					await run<boolean>(
						`const body = document.querySelector(arguments[0] + ' ul').parentElement;
						return body.scrollWidth <= body.clientWidth;`,
						DIALOG
					),
					true,
					'nothing sticks out at the side'
				);
				assert.deepEqual(await settingsOfWindows(), { 'settings-a': {}, 'settings-b': {} });
			} finally {
				await resizeApp(NORMAL_WINDOW);
			}
		});
	}

	it('saves a number on Enter and a text when Tab leaves the field, for this window alone', async () => {
		await openDialog();
		await focus('A number');
		await typeOver('12,5');
		const before = await measureDialog();

		await app.ui.press(KEYS.enter);

		await waitForSetting('settings-a', 'number', 12.5);
		assert.equal((await control('A number')).value, '12.5');
		const after = await measureDialog();
		for (const [part, place] of Object.entries(before)) {
			assert.deepEqual(after[part], place, `${part} moved`);
		}

		await focus('A text');
		await typeOver('Hi there');
		await app.ui.press(KEYS.tab);
		await waitForSetting('settings-a', 'text', 'Hi there');

		await app.ui.click(`${DIALOG} option[value="second"]`);
		await waitForSetting('settings-a', 'choice', 'second');

		await waitUntil('the values on disk', async () => {
			const saved = (await settingsOfWindows())['settings-a'];
			return saved.number === 12.5 && saved.text === 'Hi there' && saved.choice === 'second';
		});
		assert.deepEqual((await settingsOfWindows())['settings-b'], {});
		assert.equal((await readIn('settings-b')).number, 10);
	});

	it('saves what was typed when Escape closes the dialog on the field', async () => {
		await openDialog();
		await focus('A text');
		await typeOver('Bye');

		await closeDialog();

		await waitForSetting('settings-a', 'text', 'Bye');
		await waitUntil(
			'the text on disk',
			async () => (await settingsOfWindows())['settings-a'].text === 'Bye'
		);
	});

	it('does nothing with a button while a field is wrong, and goes back to that field', async () => {
		await openDialog();
		const saved = await settingsOfWindows();
		await focus('A number');
		await typeOver('99');

		await clickButton('Use for all windows');

		await waitUntil('the focus back on the field', async () => (await control('A number')).focused);
		assert.deepEqual(await control('A number'), {
			value: '99',
			focused: true,
			invalid: true,
			description: `seconds ${NUMBER_ERROR}`
		});
		assert.deepEqual(await settingsOfWindows(), saved);
	});

	/** WebKit sends no change event for a text that is back to what the last one had. */
	it('checks an entry typed back to the same text before a button goes ahead', async () => {
		await openDialog();
		const saved = await settingsOfWindows();
		await focus('A number');
		await typeOver('99');
		await app.ui.press(KEYS.tab);
		await waitUntil(NUMBER_ERROR, async () => (await control('A number')).invalid);
		await focus('A number');
		await app.ui.press(KEYS.end);
		await app.ui.press('9');
		await app.ui.press(BACKSPACE);
		assert.deepEqual(await control('A number'), {
			value: '99',
			focused: true,
			invalid: false,
			description: 'seconds'
		});

		await clickButton('Use for all windows');

		await waitUntil('the focus back on the field', async () => (await control('A number')).focused);
		assert.equal((await control('A number')).invalid, true);
		assert.deepEqual(await settingsOfWindows(), saved);
	});

	it('gives every window what was just typed, with "Use for all windows"', async () => {
		await openDialog();
		await focus('A number');
		await typeOver('30');

		await clickButton('Use for all windows');

		await waitForSetting('settings-b', 'number', 30);
		await waitForSetting('settings-b', 'choice', 'second');
		await waitForSetting('settings-b', 'text', 'Bye');
		await waitForSetting('settings-a', 'number', 30);
		await waitUntil('no window to have a value of its own', async () => {
			const saved = await settingsOfWindows();
			return Object.keys(saved['settings-a']).length === 0;
		});
		assert.deepEqual(await settingsOfWindows(), { 'settings-a': {}, 'settings-b': {} });
	});

	it('leaves a window with a value of its own alone, with "Make this the default"', async () => {
		await rpc('layout_update_instance', {
			instanceId: 'settings-b',
			patch: { settingsJson: '{"number":5}' }
		});
		await app.ui.reload();
		await ignoreFocusLossOfTheSystem(app);
		await waitForSetting('settings-b', 'number', 5);
		await openDialog();
		await focus('A text');
		await typeOver('Default');

		await clickButton('Make this the default');

		await waitUntil('the new default', async () => {
			const { [TEST_MODULE]: saved } = await rpc<Record<string, string>>('window_defaults');
			return (JSON.parse(saved) as { text?: string }).text === 'Default';
		});
		await waitForSetting('settings-b', 'text', 'Default');
		assert.equal((await readIn('settings-b')).number, 5);
	});

	/** As after an update of a module, which narrowed what its settings take. */
	it('shows the default for a stored value that no longer fits', async () => {
		await rpc('layout_update_instance', {
			instanceId: 'settings-b',
			patch: { settingsJson: '{"number":99,"choice":"third","text":5}' }
		});
		await app.ui.reload();
		await ignoreFocusLossOfTheSystem(app);

		await waitForSetting('settings-b', 'number', 30);
		assert.deepEqual(await readIn('settings-b'), {
			switch: false,
			number: 30,
			choice: 'second',
			text: 'Default'
		});
	});
});
