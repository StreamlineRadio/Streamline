import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, afterEach, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { dialogsArePlaced } from './dialogs.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { moduleScript, packModule } from './module-package.ts';
import { dragWordWithSystemMouse, putSystemMouseAside } from './system-keys.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
/** By then a key that does nothing would have done it. */
const NOTHING_MS = 300;
const MODULE = 'com.example.fields';
const LIBRARY = '[data-window-id="library-a"]';
const SEARCH = `${LIBRARY} input[type="search"]`;
const DIALOG = '[role="dialog"]';
const FOLDER_NAME = `${DIALOG} input`;
const ENCODER_NAME = `${DIALOG} input[type="text"]`;
const HOST = `${DIALOG} [data-e2e-host]`;
const PORT = `${DIALOG} input[inputmode="numeric"]`;
const PASSWORD = `${DIALOG} input[type="password"]`;
const MODULE_FRAME = '[data-window-id="fields-a"] iframe';

interface Place {
	x: number;
	y: number;
}

describe('Ctrl+Z in a text field', { skip: process.platform !== 'linux' }, () => {
	let app: RunningApp;

	const valueOf = (selector: string) =>
		app.ui.executeScript<string>(
			`const field = document.querySelector(arguments[0]);
			return field.value ?? field.textContent;`,
			selector
		);

	const waitForValue = (selector: string, value: string) =>
		waitUntil(`"${value}" in ${selector}`, async () => (await valueOf(selector)) === value).catch(
			async (err) =>
				assert.fail(`${selector} holds "${await valueOf(selector)}", not "${value}" (${err})`)
		);

	const staysAt = async (selector: string, value: string) => {
		await new Promise((resolve) => setTimeout(resolve, NOTHING_MS));
		assert.equal(await valueOf(selector), value);
	};

	const undo = () => app.ui.press(KEYS.ctrl, 'z');
	const redo = () => app.ui.press(KEYS.ctrl, KEYS.shift, 'z');

	/** Clicks in the field and types over what it holds. */
	const typeOver = async (selector: string, text: string) => {
		await app.ui.click(selector);
		await app.ui.press(KEYS.ctrl, 'a');
		await app.ui.typeInFocused(text);
		await waitForValue(selector, text);
	};

	const clickButton = async (label: string) => {
		await waitUntil(`the button "${label}"`, () =>
			app.ui.executeScript<boolean>(
				`const button = [...document.querySelectorAll('button')].find(
					({ title, textContent }) => title === arguments[0] || textContent.trim() === arguments[0]
				);
				button?.click();
				return Boolean(button);`,
				label
			)
		);
	};

	const openDialog = async (label: string, field: string) => {
		await clickButton(label);
		await waitUntil('the dialog', () =>
			app.ui.executeScript<boolean>('return document.querySelector(arguments[0]) !== null;', field)
		);
		await dialogsArePlaced(app.ui);
	};

	const openEncoder = async () => {
		await openDialog('Add encoder', ENCODER_NAME);
		await app.ui.executeScript(
			`document.querySelectorAll(arguments[0])[1].dataset.e2eHost = '';
			return null;`,
			ENCODER_NAME
		);
	};

	const closeDialog = async () => {
		await clickButton('Cancel');
		await waitUntil('the dialog to go', () =>
			app.ui.executeScript<boolean>(`return document.querySelector(arguments[0]) === null;`, DIALOG)
		);
	};

	before(
		async () => {
			app = await startApp({
				environment: {
					STREAMLINE_AUDIO_BACKEND: 'null',
					LANGUAGE: 'en',
					// No session bus: the run can't reach the keychain of the user who runs it.
					DBUS_SESSION_BUS_ADDRESS: 'unix:path=/nonexistent'
				}
			});
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			const packageFile = path.join(app.dataDir, 'fields.slplugin');
			await writeFile(packageFile, packModule(MODULE, { 'index.js': moduleScript('fields') }));
			await app.inspect.call('load_module', { path: packageFile });
			const instance = (id: string, moduleId: string, x: number, y: number) => ({
				id,
				moduleId,
				title: '',
				x,
				y,
				width: 560,
				height: 300,
				zIndex: 1,
				minimized: false,
				settingsJson: '{}'
			});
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
							instance('library-a', 'streamline.library', 20, 20),
							instance('encoders-a', 'streamline.encoders', 600, 20),
							instance('fields-a', MODULE, 20, 340)
						]
					}
				}
			});
			await app.ui.reload();
			await waitUntil(
				'the windows',
				() =>
					app.ui.executeScript<boolean>(
						'return arguments[0].every((selector) => document.querySelector(selector));',
						[SEARCH, MODULE_FRAME]
					),
				SHELL_TIMEOUT_MS
			);
			await ignoreFocusLossOfTheSystem(app);
			await app.ui.switchToFrame(MODULE_FRAME);
			await waitUntil(
				'the fields of the module',
				() => app.ui.executeScript<boolean>(`return document.querySelector('#rich') !== null;`),
				SHELL_TIMEOUT_MS
			);
			await app.ui.switchToFrame(null);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
	});

	afterEach(async () => {
		await app.ui.switchToFrame(null);
	});

	it('takes back typing, cutting and pasting in the search field, and brings it back', async () => {
		await typeOver(SEARCH, 'birch');
		await app.ui.press(KEYS.ctrl, 'a');
		await app.ui.press(KEYS.ctrl, 'x');
		await waitForValue(SEARCH, '');
		await app.ui.press(KEYS.ctrl, 'v');
		await app.ui.press(KEYS.ctrl, 'v');
		await waitForValue(SEARCH, 'birchbirch');

		await undo();
		await waitForValue(SEARCH, 'birch');
		await undo();
		await waitForValue(SEARCH, '');
		await undo();
		await waitForValue(SEARCH, 'birch');
		await undo();
		await waitForValue(SEARCH, '');
		await redo();
		await waitForValue(SEARCH, 'birch');
		await redo();
		await waitForValue(SEARCH, '');
		await app.ui.press(KEYS.ctrl, 'y');
		await waitForValue(SEARCH, 'birch');
	});

	it('brings nothing back once something else is typed', async () => {
		await typeOver(SEARCH, 'spruce');
		await typeOver(SEARCH, 'pine');
		await undo();
		await waitForValue(SEARCH, 'spruce');
		await typeOver(SEARCH, 'yew');

		await redo();

		await staysAt(SEARCH, 'yew');
	});

	it('works in the name of a folder', async () => {
		await openDialog('New folder', FOLDER_NAME);
		await typeOver(FOLDER_NAME, 'Jingles');

		await undo();
		await waitForValue(FOLDER_NAME, '');
		await redo();
		await waitForValue(FOLDER_NAME, 'Jingles');

		await closeDialog();
	});

	it('works in the dialog of an encoder, and shows no password', async () => {
		await openEncoder();
		for (const field of [ENCODER_NAME, PORT, PASSWORD]) {
			const before = await valueOf(field);
			await typeOver(field, '8010');

			await undo();
			await waitForValue(field, before);
			await redo();
			await waitForValue(field, '8010');
		}
		assert.equal(await app.ui.executeScript('return document.activeElement.type;'), 'password');

		await closeDialog();
	});

	it('gives every field its own steps, also after typing in another one', async () => {
		const before = await valueOf(SEARCH);
		await typeOver(SEARCH, 'cedar');
		await openEncoder();
		await typeOver(ENCODER_NAME, 'Main');
		await typeOver(HOST, 'example');

		await app.ui.click(ENCODER_NAME);
		await undo();
		await waitForValue(ENCODER_NAME, '');
		await undo();
		await undo();
		assert.equal(await valueOf(HOST), 'example');
		await app.ui.click(HOST);
		await undo();
		await waitForValue(HOST, '');
		await redo();
		await waitForValue(HOST, 'example');
		await app.ui.click(ENCODER_NAME);
		await redo();
		await waitForValue(ENCODER_NAME, 'Main');
		await closeDialog();

		assert.equal(await valueOf(SEARCH), 'cedar');
		await app.ui.click(SEARCH);
		await undo();
		await waitForValue(SEARCH, before);
	});

	it('never makes a text that was not there', async () => {
		await openEncoder();
		await typeOver(ENCODER_NAME, 'birch');
		await typeOver(HOST, 'x');
		await typeOver(ENCODER_NAME, 'yew');
		await app.ui.click(HOST);
		await app.ui.press('y');

		for (let press = 1; press <= 3; press++) await undo();
		await waitForValue(HOST, '');
		await app.ui.click(ENCODER_NAME);
		await undo();
		await waitForValue(ENCODER_NAME, 'birch');
		await undo();
		await waitForValue(ENCODER_NAME, '');
		await redo();
		await waitForValue(ENCODER_NAME, 'birch');
		await redo();
		await waitForValue(ENCODER_NAME, 'yew');

		await closeDialog();
	});

	it('makes a step of typing in a row, of what is taken out and after the caret has moved', async () => {
		await openEncoder();
		await typeOver(ENCODER_NAME, 'Main');
		await app.ui.press(KEYS.backspace);
		await app.ui.press(KEYS.backspace);
		await app.ui.press(KEYS.home);
		await app.ui.press('x');
		await waitForValue(ENCODER_NAME, 'xMa');

		await undo();
		await waitForValue(ENCODER_NAME, 'Ma');
		await undo();
		await waitForValue(ENCODER_NAME, 'Main');
		await app.ui.press('s');
		await waitForValue(ENCODER_NAME, 'Mains');
		await undo();
		await undo();
		await waitForValue(ENCODER_NAME, '');

		await closeDialog();
	});

	it(
		'takes back the text that the user drags within a field in one step',
		{
			skip: process.env.WAYLAND_DISPLAY !== undefined
		},
		async () => {
			const before = await valueOf(SEARCH);
			await typeOver(SEARCH, 'one two');
			const places = await app.ui.executeScript<{ word: Place; start: Place }>(
				`const field = document.querySelector(arguments[0]);
			const { left, top, height } = field.getBoundingClientRect();
			const { font, paddingLeft } = getComputedStyle(field);
			const canvasCtx = document.createElement('canvas').getContext('2d');
			canvasCtx.font = font;
			const widthOf = (text) => parseFloat(paddingLeft) + canvasCtx.measureText(text).width;
			const y = top + height / 2;
			return { word: { x: left + widthOf('one tw'), y }, start: { x: left + widthOf('') + 1, y } };`,
				SEARCH
			);
			await dragWordWithSystemMouse(app.ui, places.word, places.start);
			await waitUntil('the word at the start', async () =>
				(await valueOf(SEARCH)).startsWith('twoone')
			);
			const dragged = await valueOf(SEARCH);
			await putSystemMouseAside();

			await undo();
			await waitForValue(SEARCH, 'one two');
			await undo();
			await waitForValue(SEARCH, before);
			await redo();
			await redo();
			await waitForValue(SEARCH, dragged);
		}
	);

	it('takes back emptying the search with its button and with Escape', async () => {
		const showsMatches = (expected: boolean) =>
			waitUntil('the songs of the search', async () => {
				const text = await app.ui.text(LIBRARY);
				return text.includes('No songs match this search.') === expected;
			});
		const clickItsButton = async () => {
			const place = await app.ui.executeScript<Place>(
				`const { right, top, height } = document.querySelector(arguments[0]).getBoundingClientRect();
				return { x: right - 12, y: top + height / 2 };`,
				SEARCH
			);
			await app.ui.clickAt(place);
		};
		for (const empty of [clickItsButton, () => app.ui.press(KEYS.escape)]) {
			await typeOver(SEARCH, 'maple');
			await showsMatches(true);
			await empty();
			await waitForValue(SEARCH, '');
			await showsMatches(false);

			await undo();
			await waitForValue(SEARCH, 'maple');
			await showsMatches(true);
			await redo();
			await waitForValue(SEARCH, '');
			await showsMatches(false);
			await undo();
			await waitForValue(SEARCH, 'maple');
			await undo();
			assert.notEqual(await valueOf(SEARCH), 'maple');
		}
	});

	it('works on a keyboard without Latin letters', async () => {
		await typeOver(SEARCH, 'larch');

		await app.ui.executeScript(
			`document.querySelector(arguments[0]).dispatchEvent(new KeyboardEvent('keydown', {
				key: 'я', code: 'KeyZ', ctrlKey: true, bubbles: true, cancelable: true, composed: true
			}));
			return null;`,
			SEARCH
		);

		await waitUntil('the last text', async () => (await valueOf(SEARCH)) !== 'larch');
	});

	it('leaves a field alone that the app has filled since', async () => {
		await openEncoder();
		await typeOver(PORT, '08020');
		await app.ui.press(KEYS.tab);
		await waitForValue(PORT, '8020');

		await app.ui.click(PORT);
		await undo();
		await staysAt(PORT, '8020');
		await redo();
		await staysAt(PORT, '8020');

		await typeOver(PORT, '9');
		await undo();
		await waitForValue(PORT, '8020');
		await undo();
		await staysAt(PORT, '8020');
		await closeDialog();
	});

	it('undoes no change in the Library', async () => {
		const rpc = (command: string, args: object) => app.inspect.call('rpc', { command, args });
		const folders = () =>
			app.ui.executeScript<string>(
				`return document.querySelector(arguments[0] + ' nav[aria-label="Folders"]').textContent;`,
				LIBRARY
			);
		await rpc('library_create_folder', { parentId: null, name: 'Bumpers' });
		await rpc('library_create_folder', { parentId: null, name: 'Ads' });
		await rpc('library_sort_folders', { parentId: null });
		await waitUntil('the sorted folders', async () => /Ads.*Bumpers/s.test(await folders()));
		await typeOver(SEARCH, 'elm');

		for (let press = 1; press <= 4; press++) await undo();

		assert.notEqual(await valueOf(SEARCH), 'elm');
		assert.match(await folders(), /Ads.*Bumpers/s);
	});

	it('works in the page of a module, and leaves the app and its fields alone', async () => {
		await typeOver(SEARCH, 'fir');
		await app.ui.switchToFrame(MODULE_FRAME);
		for (const field of ['#text', '#number', '#password', '#area']) {
			await app.ui.click(field);
			for (const digit of '12') await app.ui.press(digit);
			await waitForValue(field, '12');

			await undo();
			await waitForValue(field, '');
			await redo();
			await waitForValue(field, '12');
			await undo();
			await undo();
			await waitForValue(field, '');
		}

		await app.ui.switchToFrame(null);
		await staysAt(SEARCH, 'fir');
	});

	it('takes back a number that the user changed with an arrow key', async () => {
		await app.ui.switchToFrame(MODULE_FRAME);
		await app.ui.click('#number');
		await app.ui.press('5');
		await app.ui.press(KEYS.up);
		await waitForValue('#number', '6');

		await undo();
		await waitForValue('#number', '5');
		await undo();
		await waitForValue('#number', '');
	});

	it('tells a module of the text as if the user had typed it', async () => {
		await app.ui.switchToFrame(MODULE_FRAME);
		await app.ui.executeScript(
			`window.heard = [];
			for (const type of ['input', 'change']) {
				document.querySelector('#text').addEventListener(type, (event) =>
					window.heard.push([type, event.inputType ?? '', event.target.value]));
			}
			return null;`
		);
		await app.ui.click('#text');
		await app.ui.press('7');
		await app.ui.press(KEYS.enter);
		await undo();
		await waitForValue('#text', '');
		await app.ui.press(KEYS.tab);

		await waitUntil(
			'the change',
			async () => (await app.ui.executeScript<unknown[]>('return window.heard;')).length === 4
		);
		assert.deepEqual(await app.ui.executeScript('return window.heard;'), [
			['input', 'insertText', '7'],
			['change', '', '7'],
			['input', 'historyUndo', ''],
			['change', '', '']
		]);
	});

	it('tells a module once of the text of an undo, whatever the user types after it', async () => {
		await app.ui.switchToFrame(MODULE_FRAME);
		for (const [field, leave] of [
			['#text', KEYS.tab],
			['#text', KEYS.enter],
			['#area', KEYS.tab]
		] as const) {
			const changes = () => app.ui.executeScript<string[]>('return window.changes;');
			await app.ui.executeScript(
				`const field = document.querySelector(arguments[0]);
				field.value = '';
				window.changes = [];
				field.onchange = () => window.changes.push(field.value);
				return null;`,
				field
			);
			await app.ui.click(field);
			await app.ui.press('1');
			await app.ui.press(leave);
			await app.ui.click(field);
			await app.ui.press(KEYS.ctrl, 'a');
			await app.ui.press('2');
			await app.ui.press(leave);
			await app.ui.click(field);
			assert.deepEqual(await changes(), ['1', '2']);

			// Back at the text of the undo: the webview sees no change then.
			await undo();
			await app.ui.press(KEYS.end);
			await app.ui.press('3');
			await app.ui.press(KEYS.backspace);
			await waitForValue(field, '1');
			await app.ui.press(leave);
			await app.ui.press(KEYS.tab);
			assert.deepEqual(await changes(), ['1', '2', '1']);

			// Another text, for which it sends the change itself.
			await app.ui.click(field);
			await undo();
			await waitForValue(field, '13');
			await app.ui.press(KEYS.end);
			await app.ui.press('4');
			await app.ui.press(leave);
			await app.ui.press(KEYS.tab);
			assert.deepEqual(await changes(), ['1', '2', '1', '134']);
		}
	});

	it('leaves an element with contenteditable to the module', async () => {
		await app.ui.switchToFrame(MODULE_FRAME);
		await app.ui.click('#rich');
		for (const digit of '34') await app.ui.press(digit);
		await app.ui.executeScript(
			`document.querySelector('#rich').textContent = 'filled';
			return null;`
		);

		await undo();
		await redo();

		await staysAt('#rich', 'filled');
	});
});
