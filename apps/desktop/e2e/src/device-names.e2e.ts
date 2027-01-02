import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { setTimeout } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { dialogsArePlaced, dialogsOf } from './dialogs.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { readStats } from './health.ts';
import { canRunSoundServer, SoundServer } from './sound-server.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
/** The app looks for a lost output after 1, 2, 4 and 8 s, and at once when it is in the list again. */
const RETURN_TIMEOUT_MS = 20_000;
/** How long the title bar waits for the device at most. */
const TITLE_WAIT_MS = 1_000;
/** How long the pointer rests on a title before all of it shows. */
const TOOLTIP_WAIT_MS = 500;
const USB_NODES = ['streamline-e2e-usb-a', 'streamline-e2e-usb-b'];
const THIRD_USB_NODE = 'streamline-e2e-usb-c';
const FOURTH_USB_NODE = 'streamline-e2e-usb-d';
const LONG_NODE = 'streamline-e2e-monitor';
const LONG_NAME =
	'A very long name of a monitor with speakers, digital stereo over a very long cable';
const NORMAL_WINDOW = { width: 1200, height: 640 };
const SMALL_WINDOW = { width: 320, height: 240 };
const MODULES = '[data-testid="menu-modules"]';
const SETTINGS = '[data-testid="menu-settings"]';
const CLOCK_ITEM = '[data-testid="menu-settings-audio-clock"]';

const deviceId = (node: string) => `pipewire:${node}`;

const outputWindow = (id: string, node: string, x: number, y: number, more: object = {}) => ({
	id,
	moduleId: 'streamline.local-output',
	title: '',
	x,
	y,
	width: 420,
	height: 160,
	zIndex: 1,
	minimized: false,
	settingsJson: JSON.stringify({ deviceId: deviceId(node) }),
	...more
});

const layout = (id: string, name: string, isActive: boolean, instances: object[]) => ({
	id,
	name,
	isActive,
	createdAt: 0,
	updatedAt: 0,
	instances
});

const MAIN = layout('main', 'Main', true, [
	outputWindow('usb-a', USB_NODES[0], 20, 40),
	outputWindow('usb-b', USB_NODES[1], 460, 40),
	outputWindow('booth', USB_NODES[1], 20, 220, { title: 'Booth' }),
	outputWindow('narrow', USB_NODES[1], 460, 220, { width: 200 }),
	outputWindow('folded', LONG_NODE, 680, 220, { width: 200, minimized: true }),
	// In view when the app is as small as it can be.
	outputWindow('corner', LONG_NODE, 110, 130, { width: 200, minimized: true })
]);
const EVENING = layout('evening', 'Evening', false, [
	outputWindow('evening-a', USB_NODES[0], 20, 40),
	outputWindow('evening-b', USB_NODES[1], 460, 40)
]);

const hasSoundServer = await canRunSoundServer();

/** The devices are the ones of a private sound server, so they play for nobody. */
describe('sound devices with the same name', { skip: !hasSoundServer }, () => {
	let soundServer: SoundServer;
	let dataDir: string;
	let app: RunningApp;
	/** The one that is just "USB Audio", and the one with the number. */
	let plain: string;
	let numbered: string;

	const rpc = (command: string, args: object) => app.inspect.call('rpc', { command, args });

	const start = async (language: string) => {
		const locale = language === 'nl' ? 'nl_NL.UTF-8' : 'en_US.UTF-8';
		const environment = { ...soundServer.appEnvironment, LANGUAGE: language, LC_ALL: locale };
		app = await startApp({ dataDir, environment });
		await ignoreFocusLossOfTheSystem(app);
		await app.ui.resizeWindow(NORMAL_WINDOW.width, NORMAL_WINDOW.height);
	};

	const restart = async (language = 'en') => {
		await app.stop({ keepData: true });
		await start(language);
	};

	const nameOf = (node: string) => (node === plain ? 'USB Audio' : 'USB Audio (2)');

	/** The windows `usb-a` and `usb-b` are on the devices with those names. */
	const windowOn = (node: string) => (node === USB_NODES[0] ? 'usb-a' : 'usb-b');

	const waitForTitle = (windowId: string, title: string) =>
		waitUntil(
			`${windowId} to be called ${title}`,
			async () => {
				const shown = await app.ui.executeScript<string[]>(
					`const moduleWindow = document.querySelector('[data-window-id="' + arguments[0] + '"]');
					const title = moduleWindow?.querySelector('[data-drag-handle]');
					return [moduleWindow?.getAttribute('aria-label'), title?.innerText.trim()];`,
					windowId
				);
				assert.deepEqual(shown, [title, title]);
				return true;
			},
			RETURN_TIMEOUT_MS
		);

	/** What the list in a window calls the devices, by id. The default one has "(default)" after it. */
	const listedNames = async (windowId: string) => {
		const options = await app.ui.executeScript<[string, string][]>(
			`return [...document.querySelectorAll('[data-window-id="' + arguments[0] + '"] option')]
				.map((option) => [option.value, option.textContent.trim().replace(' (default)', '')]);`,
			windowId
		);
		return new Map(options);
	};

	const pick = (windowId: string, node: string) =>
		app.ui.executeScript(
			`const list = document.querySelector('[data-window-id="' + arguments[0] + '"] select');
			list.value = arguments[1];
			list.dispatchEvent(new Event('change', { bubbles: true }));
			return null;`,
			windowId,
			deviceId(node)
		);

	const hasFocus = (selector: string) =>
		app.ui.executeScript<boolean>(
			`return document.activeElement?.closest(arguments[0]) != null;`,
			selector
		);

	const offeredClocks = async () => {
		await app.ui.click(SETTINGS);
		await waitUntil('the focus in the Settings menu', async () => !(await hasFocus(SETTINGS)));
		await app.ui.typeInFocused(KEYS.end);
		await app.ui.typeInFocused(KEYS.up);
		await waitUntil('Audio clock to have the focus', () => hasFocus(CLOCK_ITEM));
		await app.ui.typeInFocused(KEYS.right);
		const clocks = await waitUntil('the clocks', async () => {
			const texts = await app.ui.executeScript<string[]>(
				`return [...document.querySelectorAll('[data-level="sub"] [role="menuitemradio"]')]
					.map((radio) => radio.textContent.trim());`
			);
			return texts.length > 0 && texts;
		});
		await app.ui.typeInFocused(KEYS.escape);
		await app.ui.typeInFocused(KEYS.escape);
		return clocks;
	};

	const waitForToast = (text: string) =>
		waitUntil(`the message ${text}`, async () => {
			const toasts = await app.ui.executeScript<string[]>(
				`return [...document.querySelectorAll('[data-toast-id]')].map((toast) => toast.innerText);`
			);
			return toasts.some((toast) => toast.includes(text));
		});

	/** Of the title bar and the buttons in it, from the left edge of the window. */
	const titleBar = (windowId: string) =>
		app.ui.executeScript<{ buttons: number[][]; title: number[]; isCut: boolean; width: number }>(
			`const moduleWindow = document.querySelector('[data-window-id="' + arguments[0] + '"]');
			const title = moduleWindow.querySelector('[data-drag-handle]');
			const left = moduleWindow.getBoundingClientRect().left;
			const placeOf = (element) => {
				const { x, y, width, height } = element.getBoundingClientRect();
				return [x - left, y, width, height];
			};
			const all = [...title.parentElement.querySelectorAll('button')];
			return {
				buttons: all.filter((button) => button !== title).map(placeOf),
				title: placeOf(title),
				isCut: title.firstElementChild.scrollWidth > title.firstElementChild.clientWidth,
				width: moduleWindow.clientWidth
			};`,
			windowId
		);

	/** From here on, every title that shows, also for a moment, and how long its window was there by then. */
	const recordTitles = () =>
		app.ui.executeScript(
			`const seen = new Map();
			const openedAt = new Map();
			const record = () => {
				for (const moduleWindow of document.querySelectorAll('[data-window-id]')) {
					const id = moduleWindow.dataset.windowId;
					if (!openedAt.has(id)) openedAt.set(id, performance.now());
					const title = moduleWindow.querySelector('[data-title-text]');
					if (!title || getComputedStyle(title).visibility === 'hidden') continue;
					const titles = seen.get(id) ?? {};
					titles[title.textContent] ??= performance.now() - openedAt.get(id);
					seen.set(id, titles);
				}
			};
			new MutationObserver(record).observe(document.body, {
				attributes: true, childList: true, characterData: true, subtree: true
			});
			setInterval(record, 10);
			window.seenTitles = seen;
			return null;`
		);

	const seenTitles = (windowId: string) =>
		app.ui.executeScript<Record<string, number>>(
			`return window.seenTitles.get(arguments[0]) ?? {};`,
			windowId
		);

	const isThere = (selector: string) =>
		app.ui.executeScript<boolean>(
			`return document.querySelector(arguments[0]) !== null;`,
			selector
		);

	const switchLayout = async (layoutId: string) => {
		const item = `[data-testid="menu-view-layout-${layoutId}"]`;
		await app.ui.click('[data-testid="menu-view"]');
		await waitUntil('the View menu', () => isThere('[data-testid="menu-view-layout"]'));
		await app.ui.click('[data-testid="menu-view-layout"]');
		await waitUntil('the layouts', () => isThere(item));
		await app.ui.click(item);
	};

	before(
		async () => {
			soundServer = await SoundServer.start();
			for (const node of USB_NODES) await soundServer.addOutput(node, 'USB Audio');
			await soundServer.addOutput(LONG_NODE, LONG_NAME);
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			await start('en');
			await rpc('layout_save', { layout: EVENING });
			await rpc('layout_save', { layout: MAIN });
			await app.ui.reload();
			await ignoreFocusLossOfTheSystem(app);
			const names = await waitUntil(
				'the devices',
				async () => {
					const listed = await listedNames('usb-a');
					return USB_NODES.every((node) => listed.has(deviceId(node))) && listed;
				},
				SHELL_TIMEOUT_MS
			);
			const isPlain = (node: string) => names.get(deviceId(node)) === 'USB Audio';
			plain = USB_NODES.find(isPlain)!;
			numbered = USB_NODES.find((node) => !isPlain(node))!;
			assert.equal(names.get(deviceId(numbered)), 'USB Audio (2)');
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		await soundServer?.stop();
		if (dataDir) await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	it('have the same number in the title, in the list and in the menu', async () => {
		await waitForTitle(windowOn(plain), 'Local Output: USB Audio');
		await waitForTitle(windowOn(numbered), 'Local Output: USB Audio (2)');
		await waitForTitle('booth', 'Local Output: Booth');
		await waitForTitle('folded', `Local Output: ${LONG_NAME}`);

		const clocks = await offeredClocks();
		assert.deepEqual(clocks.slice(2).sort(), [LONG_NAME, 'USB Audio', 'USB Audio (2)']);
	});

	/** The tooltip that shows now, with where it is and what else is there. */
	const tooltip = () =>
		app.ui.executeScript<{ text: string; edges: number[]; page: number[] } | null>(
			`const tooltip = document.querySelector('[role="tooltip"]');
			if (!tooltip || getComputedStyle(tooltip).visibility === 'hidden') return null;
			const { left, top, right, bottom } = tooltip.getBoundingClientRect();
			return {
				text: tooltip.innerText,
				edges: [left, top, right, bottom],
				page: [innerWidth, innerHeight]
			};`
		);

	/** Of every window and all that is in it, but the tooltip. */
	const places = () =>
		app.ui.executeScript<number[][]>(
			`return [...document.querySelectorAll('[data-window-id], [data-window-id] *')]
				.filter((element) => !element.closest('[role="tooltip"]'))
				.map((element) => {
					const { x, y, width, height } = element.getBoundingClientRect();
					return [x, y, width, height];
				});`
		);

	const inTitle = (windowId: string) =>
		waitUntil(`the title of ${windowId} to be in view`, () =>
			app.ui.executeScript<{ x: number; y: number } | null>(
				`const title = document.querySelector('[data-window-id="' + arguments[0] + '"] [data-drag-handle]');
				const { x, y, height } = title.getBoundingClientRect();
				const at = { x: x + 20, y: y + height / 2 };
				return title.contains(document.elementFromPoint(at.x, at.y)) ? at : null;`,
				windowId
			)
		);

	const pointAtTitle = async (windowId: string) => app.ui.movePointer(await inTitle(windowId));

	const pointAtNothing = async () => {
		await app.ui.movePointer({ x: 5, y: 5 });
		await waitUntil('the tooltip to go', async () => (await tooltip()) === null);
	};

	it('show in full when the user points at a title that is cut, and nothing moves for it', async () => {
		await pick('narrow', LONG_NODE);
		await waitForTitle('narrow', `Local Output: ${LONG_NAME}`);
		await pointAtNothing();
		for (const [windowId, { width, height }] of [
			['narrow', NORMAL_WINDOW],
			['folded', NORMAL_WINDOW],
			['corner', SMALL_WINDOW]
		] as const) {
			await app.ui.resizeWindow(width, height);
			await waitUntil('the size of the page', () =>
				app.ui.executeScript<boolean>(`return innerWidth === arguments[0];`, width)
			);
			await pointAtTitle(windowId);

			const shown = await waitUntil(`all of the title of ${windowId}`, tooltip);

			assert.match(shown.text, new RegExp(`^Local Output: ${LONG_NAME}\\s`));
			const [left, top, right, bottom] = shown.edges;
			assert.ok(left >= 0 && top >= 0, JSON.stringify(shown));
			assert.ok(right <= shown.page[0] && bottom <= shown.page[1], JSON.stringify(shown));
			const withTooltip = await places();
			await pointAtNothing();
			assert.deepEqual(await places(), withTooltip);
		}
		await app.ui.resizeWindow(NORMAL_WINDOW.width, NORMAL_WINDOW.height);
	});

	it('show no more than the title while a drag of the window comes back over it, and after it', async () => {
		await pointAtNothing();
		const from = await inTitle('narrow');
		const topOfWindows = await app.ui.executeScript<number>(
			`window.buttonsOnTitle = [];
			const moduleWindow = document.querySelector('[data-window-id="narrow"]');
			moduleWindow
				.querySelector('[data-drag-handle]')
				.addEventListener('pointerenter', ({ buttons }) => window.buttonsOnTitle.push(buttons));
			return moduleWindow.parentElement.getBoundingClientRect().top;`
		);
		await app.ui.drag(from, from, {
			// The window stops at the menu bar, and the pointer goes on to there and comes back.
			via: [5, topOfWindows + 16].map((y) => ({ x: from.x, y })),
			beforeLettingGo: async () => {
				await waitUntil('the pointer to come back over the title', () =>
					app.ui.executeScript<boolean>('return window.buttonsOnTitle.includes(1);')
				);
				await setTimeout(TOOLTIP_WAIT_MS * 2);
				assert.equal(await tooltip(), null);
			}
		});

		await setTimeout(TOOLTIP_WAIT_MS * 2);
		assert.equal(await tooltip(), null);
		await pointAtNothing();
	});

	it('show in full for the keyboard too, until Escape', async () => {
		const focused = '[data-window-id="folded"] [data-drag-handle]';
		// Nothing matches `:focus-visible` here: the app starts behind the other windows of the system.
		await app.ui.executeScript(
			`const title = document.querySelector(arguments[0]);
			title.matches = (selector) =>
				selector === ':focus-visible' || Element.prototype.matches.call(title, selector);
			title.closest('[data-window-id]').querySelector('button[title="Settings"]').focus();
			return null;`,
			focused
		);
		await app.ui.press(KEYS.shift, KEYS.tab);
		assert.ok(await hasFocus(focused));

		const shown = await waitUntil('all of the title', tooltip);
		assert.match(shown.text, new RegExp(LONG_NAME));
		await app.ui.typeInFocused(KEYS.escape);

		await waitUntil('the tooltip to go', async () => (await tooltip()) === null);
		assert.ok(await hasFocus(focused));
	});

	it('show no more than the title when all of that fits', async () => {
		await pointAtTitle('booth');
		await setTimeout(TOOLTIP_WAIT_MS * 2);

		assert.equal(await tooltip(), null);
		const hint = await app.ui.executeScript<string>(
			`return document.querySelector('[data-window-id="booth"] [data-drag-handle]').title;`
		);
		assert.equal(hint, 'Double-click or press Enter to rename');
		await pointAtNothing();
	});

	it('are in the question before their window closes', async () => {
		const windowId = windowOn(plain);
		await app.ui.click(`[data-window-id="${windowId}"] button[title="Close window"]`);
		await waitUntil('the question', () => hasFocus(`${dialogsOf(windowId)} button`));
		await dialogsArePlaced(app.ui);

		assert.ok(await isThere(`${dialogsOf(windowId)} [title="Local Output: USB Audio"]`));
		const question = await app.ui.text(dialogsOf(windowId));
		assert.match(question, /only window that plays on USB Audio\./);
		await app.ui.typeInFocused(KEYS.escape);
		await waitUntil('the question to go', async () => !(await isThere(dialogsOf(windowId))));
	});

	it('leave the buttons in the title bar where they are, however long the name is', async () => {
		await pick('narrow', USB_NODES[0]);
		await waitForTitle('narrow', `Local Output: ${nameOf(USB_NODES[0])}`);
		const before = await titleBar('narrow');

		await pick('narrow', LONG_NODE);
		await waitForTitle('narrow', `Local Output: ${LONG_NAME}`);

		const long = await titleBar('narrow');
		assert.ok(long.isCut);
		assert.deepEqual({ ...long, isCut: before.isCut }, before);
		const folded = await titleBar('folded');
		assert.deepEqual(
			folded.buttons.map(([x, , width]) => [x, width]),
			long.buttons.map(([x, , width]) => [x, width])
		);

		await app.ui.resizeWindow(SMALL_WINDOW.width, SMALL_WINDOW.height);
		for (const windowId of ['narrow', 'folded', 'usb-a']) {
			const { buttons, title, width } = await titleBar(windowId);
			assert.ok(buttons.length >= 2);
			for (const [x, , buttonWidth] of buttons) {
				assert.ok(x >= title[0] + title[2] && x + buttonWidth <= width, windowId);
			}
		}
		await app.ui.resizeWindow(NORMAL_WINDOW.width, NORMAL_WINDOW.height);
	});

	it('show no half title while a layout opens, also when the host is slow', async () => {
		await recordTitles();
		await switchLayout('evening');
		await waitForTitle('evening-a', `Local Output: ${nameOf(USB_NODES[0])}`);
		await waitForTitle('evening-b', `Local Output: ${nameOf(USB_NODES[1])}`);
		assert.equal(Object.keys(await seenTitles('evening-a')).length, 1);
		assert.equal(Object.keys(await seenTitles('evening-b')).length, 1);

		// The host sends no state until the page has acknowledged the last one.
		await app.ui.executeScript(
			`const send = window.fetch;
			const released = new Promise((resolve) => (window.releaseStates = resolve));
			window.fetch = async (request, options) => {
				if (String(request).endsWith('/store_ack')) await released;
				return send(request, options);
			};
			window.seenTitles.clear();
			return null;`
		);
		await switchLayout('main');
		const title = 'Local Output: USB Audio';
		const windowId = windowOn(plain);
		await waitUntil(
			'the title without a device',
			async () => 'Local Output' in (await seenTitles(windowId))
		);
		await app.ui.executeScript(`window.releaseStates(); return null;`);
		await waitForTitle(windowId, title);

		const seen = await seenTitles(windowId);
		assert.deepEqual(Object.keys(seen), ['Local Output', title]);
		assert.ok(seen['Local Output'] > TITLE_WAIT_MS * 0.8, JSON.stringify(seen));
	});

	it('say nothing of a device in a new window before that has one, or has to wait for a pick', async () => {
		const windowIds = () =>
			app.ui.executeScript<string[]>(
				`return [...document.querySelectorAll('[data-window-id]')].map((it) => it.dataset.windowId);`
			);
		const before = await windowIds();
		await recordTitles();
		await app.ui.click(MODULES);
		await waitUntil('the Modules menu', () => hasFocus('[role="menu"]'));
		await app.ui.typeInFocused(KEYS.enter);
		await waitUntil('the modules', () => hasFocus('[data-level="sub"]'));
		// Only Microphone comes after Local Output.
		await app.ui.typeInFocused(KEYS.end);
		await app.ui.typeInFocused(KEYS.up);
		await app.ui.typeInFocused(KEYS.enter);
		const id = await waitUntil('the new window', async () =>
			(await windowIds()).find((windowId) => !before.includes(windowId))
		);

		await waitForTitle(id, 'Local Output: no device');
		assert.deepEqual(Object.keys(await seenTitles(id)), ['Local Output: no device']);
		assert.equal((await listedNames(id)).get(''), 'No output device');

		await pick(id, USB_NODES[0]);
		await waitForTitle(id, `Local Output: ${nameOf(USB_NODES[0])}`);
		assert.deepEqual(Object.keys(await seenTitles(id)), [
			'Local Output: no device',
			`Local Output: ${nameOf(USB_NODES[0])}`
		]);
		await rpc('layout_remove_instance', { instanceId: id });
		await app.ui.reload();
		await ignoreFocusLossOfTheSystem(app);
	});

	it('keep their number while one is unplugged, over a restart and when it is back', async () => {
		await soundServer.remove(plain);
		await waitForToast('USB Audio is gone, so nothing plays on it.');
		await waitForTitle(windowOn(plain), 'Local Output: USB Audio (missing)');
		await waitForTitle(windowOn(numbered), 'Local Output: USB Audio (2)');
		await waitForTitle('booth', 'Local Output: Booth');

		await restart();
		await waitForTitle(windowOn(plain), 'Local Output: USB Audio (missing)');
		await waitForTitle(windowOn(numbered), 'Local Output: USB Audio (2)');
		assert.equal((await listedNames('booth')).get(deviceId(numbered)), 'USB Audio (2)');

		await soundServer.addOutput(THIRD_USB_NODE, 'USB Audio');
		await soundServer.addOutput(plain, 'USB Audio');
		await waitForTitle(windowOn(plain), 'Local Output: USB Audio');
		await waitForTitle(windowOn(numbered), 'Local Output: USB Audio (2)');
		await waitUntil('the third one', async () => {
			const listed = await listedNames('booth');
			return listed.get(deviceId(THIRD_USB_NODE)) === 'USB Audio (3)';
		});
	});

	it('leave their number to the next one when they are gone and picked nowhere', async () => {
		await soundServer.remove(THIRD_USB_NODE);
		await waitUntil(
			'the third one to go',
			async () => !(await listedNames('booth')).has(deviceId(THIRD_USB_NODE))
		);

		await soundServer.addOutput(FOURTH_USB_NODE, 'USB Audio');
		await waitUntil('the fourth one', async () => {
			const listed = await listedNames('booth');
			return listed.get(deviceId(FOURTH_USB_NODE)) === 'USB Audio (3)';
		});

		await soundServer.addOutput(THIRD_USB_NODE, 'USB Audio');
		await waitUntil('the third one again', async () => {
			const listed = await listedNames('booth');
			return listed.get(deviceId(THIRD_USB_NODE)) === 'USB Audio (4)';
		});
	});

	it('play by their id, whatever their number is', async () => {
		await pick('narrow', THIRD_USB_NODE);
		await waitForTitle('narrow', 'Local Output: USB Audio (4)');

		await waitUntil('its device to be open', async () => {
			const { outputDevices } = (await readStats(app.inspect)).engine;
			assert.deepEqual(
				new Set(outputDevices as string[]),
				new Set([plain, numbered, THIRD_USB_NODE, LONG_NODE].map(deviceId))
			);
			return true;
		});
	});

	it('are in a Dutch title too', async () => {
		await soundServer.remove(numbered);
		await restart('nl');

		await waitForTitle(windowOn(plain), 'Lokale uitvoer: USB Audio');
		await waitForTitle(windowOn(numbered), 'Lokale uitvoer: USB Audio (2) (ontbreekt)');
		await waitForTitle('booth', 'Lokale uitvoer: Booth');
	});
});
