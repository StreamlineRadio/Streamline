import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const STORE_TIMEOUT_MS = 10_000;
const LINUX_ONLY = { skip: process.platform !== 'linux' };
/** The values WebDriver gives these keys. */
const KEYS = { left: '\uE012', right: '\uE014', end: '\uE010', enter: '\uE007', escape: '\uE00C' };

const BAR = '[role="menubar"]';
const MENU = '[role="menu"]';
const TITLE = {
	audio: '[data-testid="menu-audio"]',
	view: '[data-testid="menu-view"]',
	help: '[data-testid="menu-help"]'
};
const SNAP_ITEM = '[data-testid="menu-view-snap-windows"]';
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
			`const menu = document.querySelector(arguments[0]);
			return menu !== null && menu.getAttribute('aria-label') === arguments[1];`,
			MENU,
			name
		);

	const noMenuIsOpen = () =>
		run<boolean>(`return document.querySelector(arguments[0]) === null;`, MENU);

	const hasFocus = (selector: string) =>
		run<boolean>(
			`return document.activeElement === document.querySelector(arguments[0]);`,
			selector
		);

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
		await run('location.reload(); return null;');
		await waitUntil(
			'the menu bar',
			async () => (await app.ui.text(BAR)).includes('Help'),
			SHELL_TIMEOUT_MS
		);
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
		assert.deepEqual((await app.ui.text(BAR)).split(/\s+/), ['Audio', 'View', 'Help']);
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
		await waitUntil('the Help menu', () => menuIsOpen('Help'));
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

	it(
		'offers the audio hosts as a radio group, with the stored one marked',
		LINUX_ONLY,
		async () => {
			await app.ui.click(TITLE.audio);
			await waitUntil('the Audio menu', () => menuIsOpen('Audio'));

			const radios = await run<Array<{ text: string; checked: string }>>(
				`return [...document.querySelectorAll('[role="menuitemradio"]')].map((entry) => ({
				text: entry.textContent.trim(),
				checked: entry.getAttribute('aria-checked')
			}));`
			);

			assert.deepEqual(radios, [
				{ text: 'Auto', checked: 'true' },
				{ text: 'PipeWire', checked: 'false' },
				{ text: 'PulseAudio', checked: 'false' },
				{ text: 'ALSA', checked: 'false' }
			]);
			await app.ui.typeInFocused(KEYS.escape);
			await waitUntil('the menu to close', noMenuIsOpen);
		}
	);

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
