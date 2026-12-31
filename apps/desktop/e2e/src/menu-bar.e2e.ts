import assert from 'node:assert/strict';
import { after, afterEach, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { dialogsOf } from './dialogs.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const STORE_TIMEOUT_MS = 10_000;
const LINUX_ONLY = { skip: process.platform !== 'linux' };
/** The values WebDriver gives these keys. */
const KEYS = {
	left: '\uE012',
	right: '\uE014',
	up: '\uE013',
	down: '\uE015',
	end: '\uE010',
	enter: '\uE007',
	escape: '\uE00C'
};

const BAR = '[role="menubar"]';
const MENU = '[role="menu"]';
const TITLE = {
	settings: '[data-testid="menu-settings"]',
	view: '[data-testid="menu-view"]',
	help: '[data-testid="menu-help"]'
};
const SNAP_ITEM = '[data-testid="menu-view-snap-windows"]';
const GRAPHICS_ITEM = '[data-testid="menu-settings-graphics"]';
const DMABUF_ITEM = '[data-testid="menu-settings-graphics-dmabuf-renderer"]';
const AUDIO_HOST_ITEM = '[data-testid="menu-settings-audio-host"]';
const LOGO = '[data-testid="background-logo"]';

const SMALL_WINDOW = { width: 320, height: 240 };
const NORMAL_WINDOW = { width: 1280, height: 800 };

const windowInstance = (id: string, x: number, y: number) => ({
	id,
	moduleId: 'streamline.encoders',
	title: id,
	x,
	y,
	width: 300,
	height: 260,
	zIndex: 1,
	minimized: false,
	settingsJson: '{}'
});

describe('the menu bar of the real app', () => {
	let app: RunningApp;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);

	const menuIsOpen = (name: string) =>
		run<boolean>(
			`return [...document.querySelectorAll(arguments[0])].some(
				(menu) => menu.getAttribute('aria-label') === arguments[1]
			);`,
			MENU,
			name
		);

	const noMenuIsOpen = () =>
		run<boolean>(`return document.querySelector(arguments[0]) === null;`, MENU);

	const submenuIsOpen = () =>
		run<boolean>(`return document.querySelector('[data-level="sub"]') !== null;`);

	const centre = (selector: string) =>
		run<{ x: number; y: number }>(
			`const { x, y, width, height } = document.querySelector(arguments[0]).getBoundingClientRect();
			return { x: x + width / 2, y: y + height / 2 };`,
			selector
		);

	const hasFocus = (selector: string) =>
		run<boolean>(
			`return document.activeElement === document.querySelector(arguments[0]);`,
			selector
		);

	/** On Linux Graphics comes first in Settings, and Audio host after it. */
	const moveToAudioHost = async () => {
		await waitUntil('Graphics to have the focus', () => hasFocus(GRAPHICS_ITEM));
		await app.ui.typeInFocused(KEYS.down);
		await waitUntil('Audio host to have the focus', () => hasFocus(AUDIO_HOST_ITEM));
	};

	const places = (...selectors: string[]) =>
		run<number[][]>(
			`return arguments[0].map((selector) => {
				const { x, y, width, height } = document.querySelector(selector).getBoundingClientRect();
				return [x, y, width, height];
			});`,
			selectors
		);

	const showWindows = async (...instances: ReturnType<typeof windowInstance>[]) => {
		await app.inspect.call('rpc', {
			command: 'layout_save',
			args: {
				layout: {
					id: 'e2e',
					name: 'E2E',
					isActive: true,
					createdAt: 0,
					updatedAt: 0,
					instances
				}
			}
		});
		await app.ui.reload();
		await waitUntil(
			'the menu bar',
			async () => (await app.ui.text(BAR)).includes('Help'),
			SHELL_TIMEOUT_MS
		);
		await ignoreFocusLossOfTheSystem(app);
		if (instances.length > 0) {
			await waitUntil('the windows', async () =>
				run<boolean>(
					`return document.querySelectorAll('main section').length === arguments[0];`,
					instances.length
				)
			);
		}
	};

	before(
		async () => {
			app = await startApp({ environment: { STREAMLINE_AUDIO_BACKEND: 'null' } });
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text(BAR)).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			await ignoreFocusLossOfTheSystem(app);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
	});

	it('is a slim bar at the very top, with no header under it, and the windows have the rest', async () => {
		const barPlace = (await places(BAR))[0];
		const [, mainTop] = await run<number[]>(
			`const { x, y } = document.querySelector('main').getBoundingClientRect(); return [x, y];`
		);

		assert.equal(barPlace[1], 0);
		assert.ok(barPlace[3] < 40, `the bar is ${barPlace[3]} px high`);
		assert.equal(mainTop, barPlace[3]);
		assert.equal(await run<boolean>(`return document.querySelector('header') === null;`), true);
		assert.deepEqual((await app.ui.text(BAR)).split(/\s+/), [
			'Settings',
			'View',
			'Modules',
			'Help'
		]);
	});

	it('keeps a heading for screen readers, and shows no text of its own for it', async () => {
		const heading = await run<{ text: string; width: number; height: number }>(
			`const heading = document.querySelector('h1');
			const { width, height } = heading.getBoundingClientRect();
			return { text: heading.textContent, width, height };`
		);

		assert.equal(heading.text, 'Streamline');
		assert.ok(heading.width <= 1 && heading.height <= 1, 'the heading is visually hidden');
	});

	it('opens a menu, goes to the next with Right, chooses Snap windows with Enter, and closes with Escape', async () => {
		await app.ui.click(TITLE.view);
		await waitUntil('the View menu', () => menuIsOpen('View'));
		await waitUntil('Snap windows to have the focus', () => hasFocus(SNAP_ITEM));
		assert.equal(
			await app.ui.executeScript<string>(
				`return document.querySelector(arguments[0]).getAttribute('aria-checked');`,
				SNAP_ITEM
			),
			'true'
		);

		await app.ui.typeInFocused(KEYS.right);
		await waitUntil('the Modules menu', () => menuIsOpen('Modules'));
		assert.equal(
			await run<boolean>(`return document.querySelectorAll(arguments[0]).length === 1;`, MENU),
			true
		);

		await app.ui.typeInFocused(KEYS.left);
		await waitUntil('the View menu again', () => menuIsOpen('View'));
		await waitUntil('Snap windows to have the focus', () => hasFocus(SNAP_ITEM));
		await app.ui.typeInFocused(KEYS.enter);

		await app.inspect.call('wait_for', {
			instance: 'host',
			interface: 'streamline:settings@1',
			field: 'ui.snapWindows',
			equals: false,
			timeoutMs: STORE_TIMEOUT_MS
		});
		await waitUntil('the menu to close', noMenuIsOpen);
		await waitUntil('the View title to have the focus', () => hasFocus(TITLE.view));

		await app.ui.click(TITLE.view);
		await waitUntil('the View menu', () => menuIsOpen('View'));
		assert.equal(
			await run<string>(
				`return document.querySelector(arguments[0]).getAttribute('aria-checked');`,
				SNAP_ITEM
			),
			'false'
		);
		await app.ui.typeInFocused(KEYS.escape);
		await waitUntil('the menu to close', noMenuIsOpen);
		await waitUntil('the View title to have the focus', () => hasFocus(TITLE.view));
	});

	describe('the Audio host submenu of Settings', LINUX_ONLY, () => {
		const AUDIO_HOST = AUDIO_HOST_ITEM;
		const FIRST_HOST = '[data-testid="menu-settings-audio-host-auto"]';
		const ALSA = '[data-testid="menu-settings-audio-host-alsa"]';

		const openSettings = async () => {
			await app.ui.click(TITLE.settings);
			await waitUntil('the Settings menu', () => menuIsOpen('Settings'));
			await moveToAudioHost();
		};

		const closeEverything = async () => {
			await app.ui.typeInFocused(KEYS.escape);
			await app.ui.typeInFocused(KEYS.escape);
			await waitUntil('the menus to close', noMenuIsOpen);
		};

		it('opens with Right beside its entry, with the hosts as a radio group and the stored one marked', async () => {
			await openSettings();

			await app.ui.typeInFocused(KEYS.right);
			await waitUntil('the submenu', () => menuIsOpen('Audio host'));
			await waitUntil('the first host to have the focus', () => hasFocus(FIRST_HOST));

			const radios = await run<Array<{ text: string; checked: string }>>(
				`return [...document.querySelectorAll('[data-level="sub"] [role="menuitemradio"]')].map((entry) => ({
					text: entry.textContent.trim(),
					checked: entry.getAttribute('aria-checked')
				}));`
			);
			const [entry, submenu] = await places(AUDIO_HOST, '[data-level="sub"]');
			assert.deepEqual(radios, [
				{ text: 'Auto', checked: 'true' },
				{ text: 'PipeWire', checked: 'false' },
				{ text: 'PulseAudio', checked: 'false' },
				{ text: 'ALSA', checked: 'false' }
			]);
			assert.ok(submenu[0] >= entry[0] + entry[2] - 2, 'the submenu is on the right of its entry');
			assert.ok(Math.abs(submenu[1] - entry[1]) <= 8, 'the submenu is level with its entry');
			assert.equal(await menuIsOpen('Settings'), true, 'the menu of Settings is still open');
			await closeEverything();
		});

		it('closes only itself on Left, and on Escape, and the menu on the next Escape', async () => {
			await openSettings();
			await app.ui.typeInFocused(KEYS.right);
			await waitUntil('the submenu', submenuIsOpen);

			await app.ui.typeInFocused(KEYS.left);
			await waitUntil('the submenu to close', async () => !(await submenuIsOpen()));
			await waitUntil('Audio host to have the focus', () => hasFocus(AUDIO_HOST));
			assert.equal(await noMenuIsOpen(), false, 'the menu of Settings is still open');

			await app.ui.typeInFocused(KEYS.right);
			await waitUntil('the submenu', submenuIsOpen);
			await app.ui.typeInFocused(KEYS.escape);
			await waitUntil('the submenu to close', async () => !(await submenuIsOpen()));
			assert.equal(await noMenuIsOpen(), false, 'the menu of Settings is still open');

			await app.ui.typeInFocused(KEYS.escape);
			await waitUntil('the menu to close', noMenuIsOpen);
			await waitUntil('the Settings title to have the focus', () => hasFocus(TITLE.settings));
		});

		it('goes to the next menu on Right from the submenu', async () => {
			await openSettings();
			await app.ui.typeInFocused(KEYS.right);
			await waitUntil('the submenu', submenuIsOpen);

			await app.ui.typeInFocused(KEYS.right);

			await waitUntil('the View menu', () => menuIsOpen('View'));
			assert.equal(await submenuIsOpen(), false);
			await closeEverything();
		});

		it('opens when the pointer moves onto its entry, and stays open on the way to it', async () => {
			await openSettings();
			assert.equal(await submenuIsOpen(), false);

			await app.ui.movePointer(await centre(AUDIO_HOST));
			await waitUntil('the submenu', submenuIsOpen);
			await app.ui.movePointer(await centre(ALSA));

			assert.equal(await submenuIsOpen(), true);
			await closeEverything();
		});

		it('leaves everything around it in place while it opens and closes', async () => {
			const parts = [BAR, TITLE.view, TITLE.help, 'main', 'main + *'];
			const placesBefore = await places(...parts);

			await openSettings();
			await app.ui.typeInFocused(KEYS.right);
			await waitUntil('the submenu', submenuIsOpen);
			const placesWhileOpen = await places(...parts);
			await closeEverything();
			const placesAfter = await places(...parts);

			assert.deepEqual(placesWhileOpen, placesBefore);
			assert.deepEqual(placesAfter, placesBefore);
		});

		it('stores the host that is chosen, and closes everything', async () => {
			await openSettings();
			await app.ui.typeInFocused(KEYS.right);
			await waitUntil('the submenu', submenuIsOpen);

			await app.ui.click(ALSA);

			await app.inspect.call('wait_for', {
				instance: 'host',
				interface: 'streamline:settings@1',
				field: 'audio.host',
				equals: 'alsa',
				timeoutMs: STORE_TIMEOUT_MS
			});
			await waitUntil('the menus to close', noMenuIsOpen);
			await waitUntil('the Settings title to have the focus', () => hasFocus(TITLE.settings));
			await app.inspect.call('rpc', {
				command: 'settings_set',
				args: { key: 'audio.host', value: 'auto' }
			});
		});
	});

	describe('the Graphics submenu of Settings', LINUX_ONLY, () => {
		const GRAPHICS = GRAPHICS_ITEM;
		const AUDIO_HOST = AUDIO_HOST_ITEM;
		const DMABUF = DMABUF_ITEM;
		const HINT = '[data-testid="menu-settings-graphics-dmabuf-renderer-hint"]';
		const ALSA = '[data-testid="menu-settings-audio-host-alsa"]';

		const openSettings = async () => {
			await app.ui.click(TITLE.settings);
			await waitUntil('the Settings menu', () => menuIsOpen('Settings'));
			await waitUntil('Graphics to have the focus', () => hasFocus(GRAPHICS));
		};

		const openGraphics = async () => {
			await openSettings();
			await app.ui.typeInFocused(KEYS.right);
			await waitUntil('the Graphics submenu', () => menuIsOpen('Graphics'));
			await waitUntil('the item to have the focus', () => hasFocus(DMABUF));
		};

		const closeEverything = async () => {
			await app.ui.typeInFocused(KEYS.escape);
			await app.ui.typeInFocused(KEYS.escape);
			await waitUntil('the menus to close', noMenuIsOpen);
		};

		const dmabufSetting = (equals: boolean) =>
			app.inspect.call('wait_for', {
				instance: 'host',
				interface: 'streamline:settings@1',
				field: 'ui.dmabufRenderer',
				equals,
				timeoutMs: STORE_TIMEOUT_MS
			});

		it('opens beside its entry above Audio host, with a check item that is off and a note under it that it needs a restart', async () => {
			await openSettings();
			assert.equal(
				await run<boolean>(`return document.querySelector(arguments[0]) === null;`, DMABUF),
				true,
				'the item is in the Settings menu itself'
			);

			await app.ui.typeInFocused(KEYS.right);
			await waitUntil('the Graphics submenu', () => menuIsOpen('Graphics'));

			const facts = await run<{ role: string; checked: string; hint: string }>(
				`const item = document.querySelector(arguments[0]);
				return {
					role: item.getAttribute('role'),
					checked: item.getAttribute('aria-checked'),
					hint: document.querySelector(arguments[1]).textContent.trim()
				};`,
				DMABUF,
				HINT
			);
			assert.deepEqual(facts, {
				role: 'menuitemcheckbox',
				checked: 'false',
				hint: 'Uses more memory and can show blank windows on some graphics drivers. Takes effect after you restart Streamline.'
			});
			const [graphics, audioHost, submenu, dmabuf, hint] = await places(
				GRAPHICS,
				AUDIO_HOST,
				'[data-level="sub"]',
				DMABUF,
				HINT
			);
			assert.ok(audioHost[1] >= graphics[1] + graphics[3], 'Audio host is under Graphics');
			assert.ok(
				submenu[0] >= graphics[0] + graphics[2] - 2,
				'the submenu is on the right of its entry'
			);
			assert.ok(Math.abs(dmabuf[1] - graphics[1]) <= 8, 'the item is level with its entry');
			assert.ok(hint[1] >= dmabuf[1] + dmabuf[3], 'the note is under the item');
			await closeEverything();
		});

		it('is followed by Audio host for the arrow keys', async () => {
			await openSettings();

			await app.ui.typeInFocused(KEYS.down);
			await waitUntil('Audio host to have the focus', () => hasFocus(AUDIO_HOST));
			await closeEverything();
		});

		it('stores the choice when it is clicked, and closes the menu, keeping the others in place', async () => {
			const parts = [BAR, TITLE.settings, TITLE.view, TITLE.help, 'main'];
			const placesBefore = await places(...parts);
			await openSettings();
			await app.ui.click(GRAPHICS);
			await waitUntil('the Graphics submenu', () => menuIsOpen('Graphics'));

			await app.ui.click(DMABUF);

			await dmabufSetting(true);
			await waitUntil('the menu to close', noMenuIsOpen);
			assert.deepEqual(await places(...parts), placesBefore);
			await openSettings();
			await app.ui.click(GRAPHICS);
			await waitUntil('the Graphics submenu', () => menuIsOpen('Graphics'));
			assert.equal(
				await run<string>(
					`return document.querySelector(arguments[0]).getAttribute('aria-checked');`,
					DMABUF
				),
				'true'
			);
			await app.ui.click(DMABUF);
			await dmabufSetting(false);
			await waitUntil('the menu to close', noMenuIsOpen);
		});

		it('opens one submenu and then the other as the pointer moves down from Graphics to Audio host and back, and each stays open on the way into it', async () => {
			await openSettings();
			assert.equal(await submenuIsOpen(), false);

			await app.ui.movePointer(await centre(GRAPHICS));
			await waitUntil('the Graphics submenu', () => menuIsOpen('Graphics'));
			await app.ui.movePointer(await centre(DMABUF));
			assert.equal(await menuIsOpen('Graphics'), true, 'Graphics closed on the way to its item');

			await app.ui.movePointer(await centre(AUDIO_HOST));
			await waitUntil('the Audio host submenu', () => menuIsOpen('Audio host'));
			assert.equal(await menuIsOpen('Graphics'), false, 'Graphics is still open');
			await app.ui.movePointer(await centre(ALSA));
			assert.equal(await menuIsOpen('Audio host'), true, 'Audio host closed on the way to ALSA');

			await app.ui.movePointer(await centre(GRAPHICS));
			await waitUntil('the Graphics submenu', () => menuIsOpen('Graphics'));
			assert.equal(await menuIsOpen('Audio host'), false, 'Audio host is still open');
			await closeEverything();
		});

		it('keeps the keys working when the pointer goes to the other entry while the focus is in a submenu', async () => {
			await openGraphics();

			await app.ui.movePointer(await centre(AUDIO_HOST));
			await waitUntil('the Audio host submenu', () => menuIsOpen('Audio host'));
			await waitUntil('Audio host to have the focus', () => hasFocus(AUDIO_HOST));

			await app.ui.typeInFocused(KEYS.up);
			await waitUntil('Graphics to have the focus', () => hasFocus(GRAPHICS));
			await closeEverything();
		});

		it('leaves everything around it in place while one submenu opens and the other closes', async () => {
			const parts = [BAR, TITLE.view, TITLE.help, 'main', 'main + *'];
			const placesBefore = await places(...parts);

			await openGraphics();
			const placesWithGraphics = await places(...parts);
			await app.ui.typeInFocused(KEYS.escape);
			await app.ui.typeInFocused(KEYS.down);
			await app.ui.typeInFocused(KEYS.right);
			await waitUntil('the Audio host submenu', () => menuIsOpen('Audio host'));
			const placesWithAudioHost = await places(...parts);
			await closeEverything();

			assert.deepEqual(placesWithGraphics, placesBefore);
			assert.deepEqual(placesWithAudioHost, placesBefore);
			assert.deepEqual(await places(...parts), placesBefore);
		});
	});

	it('leaves everything around it in place while a menu opens and closes', async () => {
		const parts = [BAR, TITLE.view, TITLE.help, 'main', 'main + *'];
		const placesBefore = await places(...parts);

		await app.ui.click(TITLE.help);
		await waitUntil('the Help menu', () => menuIsOpen('Help'));
		const placesWhileOpen = await places(...parts);
		await app.ui.typeInFocused(KEYS.escape);
		await waitUntil('the menu to close', noMenuIsOpen);
		const placesAfter = await places(...parts);

		assert.deepEqual(placesWhileOpen, placesBefore);
		assert.deepEqual(placesAfter, placesBefore);
	});

	describe('over the module windows', () => {
		before(async () => {
			await showWindows(windowInstance('top-left', 0, 0));
		});

		it('lies above a window that reaches under it', async () => {
			await app.ui.click(TITLE.view);
			await waitUntil('the View menu', () => menuIsOpen('View'));

			const topElementIsInMenu = await run<boolean>(
				`const { x, y, width, height } = document.querySelector(arguments[0]).getBoundingClientRect();
				const top = document.elementFromPoint(x + width / 2, y + height / 2);
				return top !== null && top.closest(arguments[1]) !== null;`,
				SNAP_ITEM,
				MENU
			);
			await app.ui.typeInFocused(KEYS.escape);

			assert.equal(topElementIsInMenu, true);
		});
	});

	describe('when the window loses the focus', LINUX_ONLY, () => {
		const loseTheFocus = () => run(`window.dispatchEvent(new Event('blur')); return null;`);

		before(async () => {
			await showWindows();
		});

		it('closes the menu, and leaves the focus on its title', async () => {
			await app.ui.click(TITLE.view);
			await waitUntil('the View menu', () => menuIsOpen('View'));
			await waitUntil('Snap windows to have the focus', () => hasFocus(SNAP_ITEM));

			await loseTheFocus();

			await waitUntil('the menu to close', noMenuIsOpen);
			await waitUntil('the View title to have the focus', () => hasFocus(TITLE.view));
		});

		it('closes the Audio host submenu with its menu', async () => {
			await app.ui.click(TITLE.settings);
			await waitUntil('the Settings menu', () => menuIsOpen('Settings'));
			await moveToAudioHost();
			await app.ui.typeInFocused(KEYS.right);
			await waitUntil('the Audio host submenu', () => menuIsOpen('Audio host'));

			await loseTheFocus();

			await waitUntil('everything to close', noMenuIsOpen);
			await waitUntil('the Settings title to have the focus', () => hasFocus(TITLE.settings));
		});

		it('keeps the menu while the focus only moves inside the window', async () => {
			await app.ui.click(TITLE.view);
			await waitUntil('the View menu', () => menuIsOpen('View'));
			await run(`document.querySelector(arguments[0]).focus(); return null;`, TITLE.help);

			assert.equal(await menuIsOpen('View'), true);
			await app.ui.typeInFocused(KEYS.escape);
			await waitUntil('the menu to close', noMenuIsOpen);
		});
	});

	const middleOf = (selector: string) =>
		run<{ x: number; y: number }>(
			`const { x, y, width, height } = document.querySelector(arguments[0]).getBoundingClientRect();
			return { x: x + width / 2, y: y + height / 2 };`,
			selector
		);

	describe('next to a dialog of a module window', () => {
		const NAME = `${dialogsOf('encoders')} input`;

		const dialogIsOpen = () =>
			run<boolean>(`return document.querySelector(arguments[0]) !== null;`, NAME);

		before(async () => {
			await showWindows(windowInstance('encoders', 20, 40));
			await run(`document.querySelector('[title="Add encoder"]').click(); return null;`);
			await waitUntil('the dialog', dialogIsOpen);
			await app.ui.type(NAME, 'Draft');
		});

		it('opens its menus with the mouse, in front of the dialog, and leaves the dialog as it is', async () => {
			await app.ui.clickAt(await middleOf(TITLE.view));

			await waitUntil('the View menu', () => menuIsOpen('View'));
			assert.equal(
				await run<boolean>(
					`const dialog = document.querySelector(arguments[1]).closest('[role="dialog"]');
					const menu = document.querySelector(arguments[0]);
					const { left, right, top, bottom } = menu.getBoundingClientRect();
					const behind = dialog.getBoundingClientRect();
					const x = (Math.max(left, behind.left) + Math.min(right, behind.right)) / 2;
					const y = (Math.max(top, behind.top) + Math.min(bottom, behind.bottom)) / 2;
					return menu.contains(document.elementFromPoint(x, y));`,
					MENU,
					NAME
				),
				true
			);
			assert.equal(
				await run<string>(`return document.querySelector(arguments[0]).value;`, NAME),
				'Draft'
			);
		});

		it('closes its menu with Escape, and the dialog stays open until Escape is pressed in it', async () => {
			await app.ui.press(KEYS.escape);
			await waitUntil('the menu to close', noMenuIsOpen);
			assert.equal(await dialogIsOpen(), true);

			await run(`document.querySelector(arguments[0]).focus(); return null;`, NAME);
			await app.ui.press(KEYS.escape);
			await waitUntil('the dialog to close', async () => !(await dialogIsOpen()));
		});
	});

	describe('under a question of the app itself', () => {
		const QUESTION = '[data-modal] [role="dialog"]';

		const questionIsOpen = () =>
			run<boolean>(`return document.querySelector(arguments[0]) !== null;`, QUESTION);

		const askToQuit = async () => {
			await app.inspect.call('close_main_window');
			await waitUntil('the question', questionIsOpen);
		};

		before(async () => {
			await showWindows(windowInstance('encoders', 20, 40));
			await app.inspect.call('set_on_air', { encoderId: 'main', onAir: true });
		});

		after(async () => {
			await app.inspect.call('set_on_air', { encoderId: 'main', onAir: false });
		});

		it('is covered by the backdrop of the question, and does not answer a click or a key', async () => {
			await askToQuit();

			const coveredWhenNotInert = await run<boolean>(
				`const bar = document.querySelector(arguments[0]);
				const { x, y, width, height } = document.querySelector(arguments[1]).getBoundingClientRect();
				bar.inert = false;
				const top = document.elementFromPoint(x + width / 2, y + height / 2);
				bar.inert = true;
				return top !== null && top.closest('[data-modal]') !== null;`,
				BAR,
				TITLE.view
			);
			await app.ui.clickAt(await middleOf(TITLE.view));
			await run(`document.querySelector(arguments[0]).focus(); return null;`, TITLE.view);

			assert.equal(coveredWhenNotInert, true);
			assert.equal(
				await run<boolean>(`return document.querySelector(arguments[0]).inert;`, BAR),
				true
			);
			assert.equal(await hasFocus(TITLE.view), false);
			assert.equal(await noMenuIsOpen(), true);
			assert.equal(await questionIsOpen(), true);
		});

		it('leaves Escape to the question, and works again when that is gone', async () => {
			await app.ui.press(KEYS.escape);

			await waitUntil('the question to close', async () => !(await questionIsOpen()));
			assert.equal(await noMenuIsOpen(), true);
			await app.ui.click(TITLE.view);
			await waitUntil('the View menu', () => menuIsOpen('View'));
			await app.ui.typeInFocused(KEYS.escape);
			await waitUntil('the menu to close', noMenuIsOpen);
		});

		it('closes an open menu when the question opens, and Escape then closes only the question', async () => {
			await app.ui.click(TITLE.view);
			await waitUntil('the View menu', () => menuIsOpen('View'));

			await askToQuit();
			await waitUntil('the menu to close', noMenuIsOpen);
			await app.ui.press(KEYS.escape);

			await waitUntil('the question to close', async () => !(await questionIsOpen()));
			assert.equal(await noMenuIsOpen(), true);
		});
	});

	describe('in a small window', () => {
		before(async () => {
			await showWindows();
			await app.ui.resizeWindow(SMALL_WINDOW.width, SMALL_WINDOW.height);
			await waitUntil(
				'the window to be small',
				async () => (await run<number>(`return window.innerWidth;`)) <= SMALL_WINDOW.width
			);
		});

		after(async () => {
			await app.ui.resizeWindow(NORMAL_WINDOW.width, NORMAL_WINDOW.height);
		});

		it('keeps the menu of the last title inside the window, and the last entry within reach', async () => {
			await app.ui.click(TITLE.help);
			await waitUntil('the Help menu', () => menuIsOpen('Help'));
			await app.ui.typeInFocused(KEYS.end);

			const fit = await run<{
				left: number;
				right: number;
				top: number;
				bottom: number;
				width: number;
				height: number;
				lastIsVisible: boolean;
			}>(
				`const menu = document.querySelector(arguments[0]);
				const { left, right, top, bottom } = menu.getBoundingClientRect();
				const last = document.activeElement.getBoundingClientRect();
				return {
					left, right, top, bottom,
					width: window.innerWidth,
					height: window.innerHeight,
					lastIsVisible: last.top >= top && last.bottom <= bottom
				};`,
				MENU
			);
			await app.ui.typeInFocused(KEYS.escape);

			assert.ok(
				fit.left >= 0 && fit.right <= fit.width,
				`the menu spans ${fit.left} to ${fit.right} of ${fit.width}`
			);
			assert.ok(
				fit.top >= 0 && fit.bottom <= fit.height,
				`the menu spans ${fit.top} to ${fit.bottom} of ${fit.height}`
			);
			assert.equal(fit.lastIsVisible, true);
		});
	});

	describe('a submenu in a small window', LINUX_ONLY, () => {
		before(async () => {
			await showWindows();
			await app.ui.resizeWindow(SMALL_WINDOW.width, SMALL_WINDOW.height);
			await waitUntil(
				'the window to be small',
				async () => (await run<number>(`return window.innerWidth;`)) <= SMALL_WINDOW.width
			);
		});

		after(async () => {
			await app.ui.resizeWindow(NORMAL_WINDOW.width, NORMAL_WINDOW.height);
		});

		for (const name of ['Graphics', 'Audio host']) {
			it(`of ${name} stays inside the window, with its entries within reach`, async () => {
				await app.ui.click(TITLE.settings);
				await waitUntil('the Settings menu', () => menuIsOpen('Settings'));
				if (name === 'Audio host') await moveToAudioHost();
				else await waitUntil('Graphics to have the focus', () => hasFocus(GRAPHICS_ITEM));
				await app.ui.typeInFocused(KEYS.right);
				await waitUntil('the submenu', () => menuIsOpen(name));

				const fit = await run<{
					left: number;
					right: number;
					top: number;
					bottom: number;
					width: number;
					height: number;
					firstIsOnTop: boolean;
				}>(
					`const submenu = document.querySelector('[data-level="sub"]');
				const { left, right, top, bottom } = submenu.getBoundingClientRect();
				const first = submenu.querySelector('button').getBoundingClientRect();
				const topmost = document.elementFromPoint(first.x + first.width / 2, first.y + first.height / 2);
				return {
					left, right, top, bottom,
					width: window.innerWidth,
					height: window.innerHeight,
					firstIsOnTop: topmost !== null && submenu.contains(topmost)
				};`
				);
				await app.ui.typeInFocused(KEYS.escape);
				await app.ui.typeInFocused(KEYS.escape);

				assert.ok(
					fit.left >= 0 && fit.right <= fit.width,
					`the submenu spans ${fit.left} to ${fit.right} of ${fit.width}`
				);
				assert.ok(
					fit.top >= 0 && fit.bottom <= fit.height,
					`the submenu spans ${fit.top} to ${fit.bottom} of ${fit.height}`
				);
				assert.equal(fit.firstIsOnTop, true);
			});
		}

		it('leaves the mouse a way to each entry under the one that is open', async () => {
			/** The place on an entry that is nearest to the middle and not covered by the submenu. */
			const freePlaceOn = (selector: string) =>
				run<{ x: number; y: number } | null>(
					`const entry = document.querySelector(arguments[0]);
					const { left, right, top, height } = entry.getBoundingClientRect();
					const y = Math.round(top + height / 2);
					for (let fromMiddle = 0; fromMiddle < (right - left) / 2; fromMiddle++) {
						for (const x of [(left + right) / 2 - fromMiddle, (left + right) / 2 + fromMiddle]) {
							if (entry.contains(document.elementFromPoint(x, y))) return { x, y };
						}
					}
					return null;`,
					selector
				);
			await app.ui.click(TITLE.settings);
			await waitUntil('the Settings menu', () => menuIsOpen('Settings'));
			const entriesBelow = await run<{ selector: string; name: string }[]>(
				`const entries = [...document.querySelectorAll('[data-submenu-parent]:not(:disabled)')];
				return entries.slice(entries.indexOf(document.querySelector(arguments[0])) + 1).map((entry) => ({
					selector: '[data-testid="' + entry.dataset.testid + '"]',
					name: entry.textContent.trim()
				}));`,
				GRAPHICS_ITEM
			);
			assert.ok(entriesBelow.length > 0);

			for (const { selector, name } of entriesBelow) {
				const graphics = await freePlaceOn(GRAPHICS_ITEM);
				assert.ok(graphics, 'Graphics is covered');
				await app.ui.movePointer(graphics);
				await waitUntil('the submenu of Graphics', () => menuIsOpen('Graphics'));

				const place = await freePlaceOn(selector);
				assert.ok(place, `${name} is covered`);
				await app.ui.movePointer({ x: place.x, y: graphics.y });
				await app.ui.movePointer(place);

				await waitUntil(`the submenu of ${name}`, () => menuIsOpen(name));
			}

			await app.ui.press(KEYS.escape);
			await app.ui.press(KEYS.escape);
			await waitUntil('the menus to close', noMenuIsOpen);
		});
	});

	for (const { width, height } of [SMALL_WINDOW, { width: 400, height: 300 }]) {
		describe(`a click on an entry with a submenu, at ${width}x${height}`, LINUX_ONLY, () => {
			before(async () => {
				await showWindows();
				await app.ui.resizeWindow(width, height);
				await waitUntil(
					'the window to be small',
					async () => (await run<number>(`return window.innerWidth;`)) <= width
				);
			});

			after(async () => {
				await app.ui.resizeWindow(NORMAL_WINDOW.width, NORMAL_WINDOW.height);
			});

			const openMenu = async (title: string) => {
				// A menu that opens under the mouse opens the submenu there.
				await app.ui.movePointer({ x: width - 3, y: height - 3 }, 0);
				await app.ui.click(title);
				await waitUntil('the menu', async () => !(await noMenuIsOpen()));
			};

			const closeMenu = async () => {
				await app.ui.press(KEYS.escape);
				await app.ui.press(KEYS.escape);
				await waitUntil('the menu to close', noMenuIsOpen);
			};

			afterEach(closeMenu);

			const testIdsOf = (selector: string) =>
				run<string[]>(
					`return [...document.querySelectorAll(arguments[0])].map(({ dataset }) => dataset.testid);`,
					selector
				);

			it('opens it, and picks nothing in it, wherever the mouse is on the entry', async () => {
				const checked: string[] = [];
				for (const menu of await testIdsOf('[data-title]')) {
					const title = `[data-testid="${menu}"]`;
					await openMenu(title);
					const entries = await testIdsOf('[data-submenu-parent]:not(:disabled)');
					await closeMenu();

					for (const entry of entries) {
						const selector = `[data-testid="${entry}"]`;
						for (const part of [0.02, 0.5, 0.98]) {
							await openMenu(title);
							const [[x, y, entryWidth, entryHeight]] = await places(selector);
							const at = { x: x + entryWidth * part, y: y + entryHeight / 2 };
							await app.ui.movePointer(at);
							await waitUntil(`the submenu of ${entry}`, submenuIsOpen);

							const underTheMouse = await run<string>(
								`const { x, y, selector } = arguments[0];
								const element = document.elementFromPoint(x, y).closest('button, [role="menu"]');
								return element.matches(selector) ? 'the entry' : element.textContent.trim();`,
								{ x: Math.round(at.x), y: Math.round(at.y), selector }
							);
							assert.equal(underTheMouse, 'the entry', `at ${part} of ${entry}`);
							await app.ui.clickAt(at);

							await waitUntil('the focus to go into the submenu', () =>
								run<boolean>(
									`return !!document.querySelector('[data-level="sub"]')?.contains(document.activeElement);`
								)
							);
							await closeMenu();
						}
						checked.push(entry);
					}
				}

				for (const entry of ['menu-settings-audio-host', 'menu-modules-add-window']) {
					assert.ok(checked.includes(entry), `${entry} was not there`);
				}
			});
		});
	}

	describe('the logo in the background', () => {
		const geometry = () =>
			run<{
				main: { x: number; y: number; width: number; height: number };
				logo: { x: number; y: number; width: number; height: number };
				mainScrolls: boolean;
				pageScrolls: boolean;
			}>(
				`const rect = ({ x, y, width, height }) => ({ x, y, width, height });
				const main = document.querySelector('main');
				const page = document.documentElement;
				return {
					main: rect(main.getBoundingClientRect()),
					logo: rect(document.querySelector(arguments[0]).getBoundingClientRect()),
					mainScrolls: main.scrollWidth > main.clientWidth || main.scrollHeight > main.clientHeight,
					pageScrolls: page.scrollWidth > page.clientWidth || page.scrollHeight > page.clientHeight
				};`,
				LOGO
			);

		const centreOfMain = () =>
			run<{ x: number; y: number }>(
				`const { x, y, width, height } = document.querySelector('main').getBoundingClientRect();
				return { x: x + width / 2, y: y + height / 2 };`
			);

		const elementAt = (point: { x: number; y: number }) =>
			run<{ isLogo: boolean; inWindow: boolean; inMain: boolean }>(
				`const top = document.elementFromPoint(arguments[0].x, arguments[0].y);
				return {
					isLogo: top === document.querySelector(arguments[1]),
					inWindow: top !== null && top.closest('main section') !== null,
					inMain: top !== null && top.closest('main') !== null
				};`,
				point,
				LOGO
			);

		it('sits in the middle of the area for the windows, at half of its smaller side', async () => {
			await showWindows(windowInstance('aside', 10, 10));

			const { main, logo, mainScrolls, pageScrolls } = await geometry();

			const side = Math.min(main.width, main.height) / 2;
			assert.ok(Math.abs(logo.width - side) <= 1, `the logo is ${logo.width} wide, not ${side}`);
			assert.ok(Math.abs(logo.height - side) <= 1);
			assert.ok(Math.abs(logo.x + logo.width / 2 - (main.x + main.width / 2)) <= 1);
			assert.ok(Math.abs(logo.y + logo.height / 2 - (main.y + main.height / 2)) <= 1);
			assert.equal(mainScrolls, false);
			assert.equal(pageScrolls, false);
		});

		it('takes no click in the empty middle of the background: it lands on the area of the windows', async () => {
			const result = await elementAt(await centreOfMain());

			assert.deepEqual(result, { isLogo: false, inWindow: false, inMain: true });
		});

		it('lies behind a window that is moved over it', async () => {
			const { main } = await geometry();
			await showWindows(
				windowInstance(
					'middle',
					Math.round(main.width / 2 - 150),
					Math.round(main.height / 2 - 130)
				)
			);

			const result = await elementAt(await centreOfMain());

			assert.equal(result.inWindow, true);
			assert.equal(result.isLogo, false);
		});

		it('stays in the middle, and adds no scrollbar, in a small window', async () => {
			await showWindows();
			await app.ui.resizeWindow(SMALL_WINDOW.width, SMALL_WINDOW.height);
			try {
				await waitUntil(
					'the window to be small',
					async () => (await run<number>(`return window.innerWidth;`)) <= SMALL_WINDOW.width
				);

				const { main, logo, mainScrolls, pageScrolls } = await geometry();

				const side = Math.min(main.width, main.height) / 2;
				assert.ok(Math.abs(logo.width - side) <= 1, `the logo is ${logo.width} wide, not ${side}`);
				assert.ok(Math.abs(logo.x + logo.width / 2 - (main.x + main.width / 2)) <= 1);
				assert.ok(Math.abs(logo.y + logo.height / 2 - (main.y + main.height / 2)) <= 1);
				assert.equal(mainScrolls, false);
				assert.equal(pageScrolls, false);
			} finally {
				await app.ui.resizeWindow(NORMAL_WINDOW.width, NORMAL_WINDOW.height);
			}
		});
	});
});
