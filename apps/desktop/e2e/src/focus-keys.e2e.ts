import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { loadWithSettings } from './load-module.ts';
import { packModule, SETTINGS_OF_EVERY_KIND } from './module-package.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
/** The values WebDriver gives these keys. */
const KEYS = {
	enter: '\uE007',
	space: '\uE00D',
	down: '\uE015',
	f5: '\uE035',
	escape: '\uE00C'
};
const SETTINGS_MODULE = 'com.example.switch';
const VIEW_MENU = '[data-testid="menu-view"]';
const LAYOUT_ITEM = '[data-testid="menu-view-layout"]';
const SNAP_ITEM = '[data-testid="menu-view-snap-windows"]';
const DIALOG_INPUT = '[role="dialog"] input[type="text"]';
const SWITCH = '[data-dialog-of="settings-1"] input[role="switch"]';
const CHECKBOX = '[data-dialog-of="encoders-1"] input[type="checkbox"]';

interface KeyDown {
	code: string;
	prevented: boolean;
}

describe('the keys the app captures', () => {
	let app: RunningApp;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);

	/** The Space and F-key presses the page has seen since the last call, as the page sees them: after the app has had its say. */
	const takeKeyDowns = () =>
		run<KeyDown[]>(`const seen = window.__keyDowns; window.__keyDowns = []; return seen;`);

	const hasButton = (label: string) =>
		run<boolean>(
			`return [...document.querySelectorAll('button')].some(
				(candidate) => candidate.title === arguments[0] || candidate.textContent.trim() === arguments[0]
			);`,
			label
		);

	const clickButton = (label: string) =>
		run<boolean>(
			`const button = [...document.querySelectorAll('button')].find(
				(candidate) => candidate.title === arguments[0] || candidate.textContent.trim() === arguments[0]
			);
			button?.click();
			return Boolean(button);`,
			label
		);

	before(
		async () => {
			app = await startApp();
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			await loadWithSettings(
				app,
				SETTINGS_MODULE,
				packModule(
					SETTINGS_MODULE,
					{ 'index.js': 'export const mount = () => {};' },
					{ settings: SETTINGS_OF_EVERY_KIND }
				)
			);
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
							{
								id: 'encoders-1',
								moduleId: 'streamline.encoders',
								title: 'Encoders',
								x: 20,
								y: 40,
								width: 560,
								height: 420,
								zIndex: 1,
								minimized: false,
								settingsJson: '{}'
							},
							{
								id: 'settings-1',
								moduleId: SETTINGS_MODULE,
								title: '',
								// Not at the top right, where the messages of the app show: without a sound
								// device, as in CI, one says so there and takes the clicks on what is under it.
								x: 20,
								y: 480,
								width: 320,
								height: 240,
								zIndex: 1,
								minimized: false,
								settingsJson: '{}'
							}
						]
					}
				}
			});
			await app.ui.reload();
			await waitUntil('the encoders window', () => hasButton('Add encoder'), SHELL_TIMEOUT_MS);
			await ignoreFocusLossOfTheSystem(app);
			await run(
				`window.__keyDowns = [];
				window.addEventListener('keydown', (event) => {
					if (/^(Space|F\\d+)$/.test(event.code)) {
						window.__keyDowns.push({ code: event.code, prevented: event.defaultPrevented });
					}
				});
				return null;`
			);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
	});

	it('keeps Space and F5 from the page, so a menu entry with the focus does not choose and the page does not reload', async () => {
		const hasFocus = (selector: string) =>
			run<boolean>(
				`return document.activeElement === document.querySelector(arguments[0]);`,
				selector
			);
		await app.ui.click(VIEW_MENU);
		await waitUntil('the first menu entry to have the focus', () => hasFocus(LAYOUT_ITEM));
		await app.ui.typeInFocused(KEYS.down);
		await waitUntil('the menu entry to have the focus', () => hasFocus(SNAP_ITEM));
		const wasChecked = await run<string>(
			`return document.querySelector(arguments[0]).getAttribute('aria-checked');`,
			SNAP_ITEM
		);

		await app.ui.typeInFocused(KEYS.space);
		await app.ui.typeInFocused(KEYS.f5);

		assert.deepEqual(await takeKeyDowns(), [
			{ code: 'Space', prevented: true },
			{ code: 'F5', prevented: true }
		]);
		assert.equal(
			await run<string>(
				`return document.querySelector(arguments[0])?.getAttribute('aria-checked') ?? null;`,
				SNAP_ITEM
			),
			wasChecked,
			'the menu is still open, and Snap windows is as it was'
		);
		await app.ui.typeInFocused(KEYS.escape);
		await waitUntil('the menu to close', () =>
			run<boolean>(`return document.querySelector('[role="menu"]') === null;`)
		);
	});

	describe('a control that a browser operates with Space', () => {
		const isThere = (selector: string) =>
			run<boolean>(`return document.querySelector(arguments[0]) !== null;`, selector);
		const focus = (selector: string) =>
			run<null>(`document.querySelector(arguments[0]).focus(); return null;`, selector);
		const isChecked = (selector: string) =>
			run<boolean>(`return document.querySelector(arguments[0]).checked;`, selector);

		/** Space leaves it as it is, and Enter turns it on and off again. */
		const takesEnter = async (selector: string) => {
			await focus(selector);
			const atFirst = await isChecked(selector);

			await app.ui.typeInFocused(KEYS.space);
			assert.equal(await isChecked(selector), atFirst, 'Space stays free for hotkeys');
			await app.ui.typeInFocused(KEYS.enter);
			assert.equal(await isChecked(selector), !atFirst);
			await app.ui.typeInFocused(KEYS.enter);
			assert.equal(await isChecked(selector), atFirst);
		};

		const closeDialog = async (selector: string) => {
			await app.ui.typeInFocused(KEYS.escape);
			await waitUntil('the dialog to close', async () => !(await isThere(selector)));
		};

		const isSaved = (settingsJson: string) =>
			waitUntil(`the window to have ${settingsJson}`, async () => {
				const { instances } = await app.inspect.call<{
					instances: { id: string; settingsJson: string }[];
				}>('rpc', { command: 'layout_active', args: {} });
				const saved = instances.find(({ id }) => id === 'settings-1');
				return saved?.settingsJson === settingsJson;
			});

		it('turns a switch of the settings on and off with Enter, and saves it', async () => {
			await app.ui.click('[data-window-id="settings-1"] button[title="Settings"]');
			await waitUntil('the switch', () => isThere(SWITCH));

			await takesEnter(SWITCH);
			await app.ui.typeInFocused(KEYS.enter);
			await isSaved('{"switch":true}');

			await closeDialog(SWITCH);
		});

		it('ticks and clears a checkbox with Enter', async () => {
			await clickButton('Add encoder');
			await waitUntil('the checkbox', () => isThere(CHECKBOX));

			await takesEnter(CHECKBOX);

			await closeDialog(CHECKBOX);
		});

		/** No radio button or form with a checkbox is on screen without a server, so the page gets them. */
		it('chooses a radio button with Enter, and ticks a checkbox without sending its form', async () => {
			await run(
				`window.__sent = 0;
				document.body.insertAdjacentHTML('beforeend',
					'<form id="probe"><input type="radio"><input type="checkbox"><button>Send</button></form>');
				document.querySelector('#probe').addEventListener('submit', (event) => {
					event.preventDefault();
					window.__sent += 1;
				});
				return null;`
			);
			try {
				await focus('#probe input[type="radio"]');
				await app.ui.typeInFocused(KEYS.enter);
				assert.equal(await isChecked('#probe input[type="radio"]'), true);

				await takesEnter('#probe input[type="checkbox"]');

				assert.equal(await run<number>('return window.__sent;'), 0);
			} finally {
				await run(`document.querySelector('#probe').remove(); return null;`);
			}
		});
	});

	describe('while a text field has the focus', () => {
		before(async () => {
			await clickButton('Add encoder');
			await waitUntil('the name field', () =>
				run<boolean>(`return document.querySelector(arguments[0]) !== null;`, DIALOG_INPUT)
			);
			await takeKeyDowns();
		});

		it('types a space and leaves F5 alone', async () => {
			await app.ui.type(DIALOG_INPUT, `a${KEYS.space}b`);
			await app.ui.type(DIALOG_INPUT, KEYS.f5);

			assert.deepEqual(await takeKeyDowns(), [
				{ code: 'Space', prevented: false },
				{ code: 'F5', prevented: false }
			]);
			assert.equal(
				await run<string>(`return document.querySelector(arguments[0]).value;`, DIALOG_INPUT),
				'a b'
			);
		});

		it('takes Space again once the focus is on a button, which then does not press', async () => {
			const cancelHasFocus = await run<boolean>(
				`const cancel = [...document.querySelectorAll('[role="dialog"] button')].find(
					(candidate) => candidate.textContent.trim() === 'Cancel'
				);
				cancel.focus();
				return document.activeElement === cancel;`
			);
			assert.ok(cancelHasFocus, 'Cancel has the focus');

			await app.ui.typeInFocused(KEYS.space);

			assert.deepEqual(await takeKeyDowns(), [{ code: 'Space', prevented: true }]);
			assert.ok(
				await run<boolean>(`return document.querySelector('[role="dialog"]') !== null;`),
				'Space did not press Cancel'
			);
		});
	});
});
