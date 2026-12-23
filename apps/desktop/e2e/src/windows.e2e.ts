import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
/** What the page needs after a resize to move the windows, if it were going to. */
const SETTLE_MS = 300;
/** The most the workspace is narrower than the window it is in. */
const WINDOW_BORDER = 40;

const BAR = '[role="menubar"]';
const WORKSPACE = 'main > div';
const VIEW_TITLE = '[data-testid="menu-view"]';
const BRING_ITEM = '[data-testid="menu-view-bring-windows-into-view"]';

/** What `TITLE_BAR_HEIGHT` of the UI says, which decides what windows can still be reached. */
const TITLE_BAR_HEIGHT = 32;

/** More presses of Tab than it takes to get from the menu bar through every window. */
const MOST_TAB_PRESSES = 60;

const BIG_WINDOW = { width: 1280, height: 800 };
const SMALL_WINDOW = { width: 640, height: 480 };

interface Place {
	x: number;
	y: number;
	width: number;
	height: number;
}

const instance = (id: string, x: number, y: number, zIndex: number) => ({
	id,
	moduleId: 'streamline.encoders',
	title: id,
	x,
	y,
	width: 300,
	height: 260,
	zIndex,
	minimized: false,
	settingsJson: '{}'
});

/** In a layout made on a big screen, some windows are far right, or out of the small window. */
const WINDOWS = [
	instance('inside', 20, 20, 1),
	instance('partly', 500, 300, 2),
	instance('edge', 1100, 80, 3),
	instance('far', 3000, 100, 4)
];
const SAVED: Record<string, Place> = Object.fromEntries(
	WINDOWS.map(({ id, x, y, width, height }) => [id, { x, y, width, height }])
);

describe('the module windows of the real app', () => {
	let app: RunningApp;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);

	/** Where each window is, from the top left corner of the workspace. */
	const places = () =>
		run<Record<string, Place>>(
			`const origin = document.querySelector(arguments[0]).getBoundingClientRect();
			return Object.fromEntries(
				[...document.querySelectorAll(arguments[0] + ' > section[data-window-id]')].map((section) => {
					const { x, y, width, height } = section.getBoundingClientRect();
					const [left, top] = [x - origin.x, y - origin.y].map(Math.round);
					return [section.dataset.windowId, { x: left, y: top, width: Math.round(width), height: Math.round(height) }];
				})
			);`,
			WORKSPACE
		);

	const workspaceSize = () =>
		run<{ width: number; height: number }>(
			`const { width, height } = document.querySelector(arguments[0]).getBoundingClientRect();
			return { width, height };`,
			WORKSPACE
		);

	/** Where the workspace itself is on the screen, which changes when a part around it scrolls. */
	const workspacePlace = () =>
		run<Place>(
			`const { x, y, width, height } = document.querySelector(arguments[0]).getBoundingClientRect();
			return { x, y, width, height };`,
			WORKSPACE
		);

	const focusedWindow = () =>
		run<string | null>(
			`return document.activeElement.closest('[data-window-id]')?.dataset.windowId ?? null;`
		);

	/** The places the host has for the windows: the ones that are saved. */
	const savedPlaces = async () => {
		const layout = await app.inspect.call<unknown>('rpc', { command: 'layout_active', args: {} });
		assert.ok(isRecord(layout) && Array.isArray(layout.instances));
		return Object.fromEntries(
			layout.instances
				.filter(isRecord)
				.map(({ id, x, y, width, height }) => [id, { x, y, width, height }])
		);
	};

	const showWindows = async () => {
		await app.inspect.call('rpc', {
			command: 'layout_save',
			args: {
				layout: {
					id: 'e2e',
					name: 'E2E',
					isActive: true,
					createdAt: 0,
					updatedAt: 0,
					instances: WINDOWS
				}
			}
		});
		await app.ui.reload();
		await waitUntil(
			'the windows',
			async () => Object.keys(await places()).length === WINDOWS.length,
			SHELL_TIMEOUT_MS
		);
		await ignoreFocusLossOfTheSystem(app);
	};

	const resizeWindowTo = async ({ width, height }: { width: number; height: number }) => {
		await app.ui.resizeWindow(width, height);
		await waitUntil(
			'the workspace to follow the window',
			async () => {
				const workspace = await workspaceSize();
				return workspace.width <= width && workspace.width > width - WINDOW_BORDER;
			},
			SHELL_TIMEOUT_MS
		);
		await sleep(SETTLE_MS);
	};

	const isInside = (place: Place, workspace: { width: number; height: number }) =>
		place.x >= 0 &&
		place.y >= 0 &&
		place.x + place.width <= workspace.width &&
		place.y + place.height <= workspace.height;

	/** Where on the screen a point in a window is, for the pointer. */
	const onScreen = (place: Place, dx: number, dy: number) =>
		run<{ x: number; y: number }>(
			`const origin = document.querySelector(arguments[0]).getBoundingClientRect();
			return { x: origin.x + arguments[1] + arguments[3], y: origin.y + arguments[2] + arguments[4] };`,
			WORKSPACE,
			place.x,
			place.y,
			dx,
			dy
		);

	before(
		async () => {
			app = await startApp({ environment: { STREAMLINE_AUDIO_BACKEND: 'null' } });
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text(BAR)).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			await app.inspect.call('rpc', {
				command: 'settings_set',
				args: { key: 'ui.snapWindows', value: false }
			});
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
	});

	describe('in a layout made on a bigger screen', () => {
		before(showWindows);

		it('are where they were saved, with the size they were saved with, also when that is outside the app', async () => {
			assert.deepEqual(await places(), SAVED);
		});

		it('are cut off by the edge of the app, with no scrollbar to reach the part outside', async () => {
			const scrolling = await run<string[]>(
				`const scrollable = [];
				for (let element = document.querySelector(arguments[0]); element; element = element.parentElement) {
					const { overflowX, overflowY } = getComputedStyle(element);
					if ([overflowX, overflowY].some((overflow) => ['auto', 'scroll'].includes(overflow))) {
						scrollable.push(element.tagName);
					}
				}
				const page = document.scrollingElement;
				if (page.scrollWidth > page.clientWidth || page.scrollHeight > page.clientHeight) {
					scrollable.push('page');
				}
				return scrollable;`,
				WORKSPACE
			);

			assert.deepEqual(scrolling, []);
		});

		it('saves nothing for it', async () => {
			assert.deepEqual(await savedPlaces(), SAVED);
		});

		it('has the title bars the rule for the windows that can be reached goes by', async () => {
			const ends = await run<number[]>(
				`return [...document.querySelectorAll('[data-drag-handle]')].map(
					(handle) =>
						handle.getBoundingClientRect().bottom - handle.closest('section').getBoundingClientRect().top
				);`
			);

			assert.deepEqual(
				ends,
				WINDOWS.map(() => TITLE_BAR_HEIGHT)
			);
		});
	});

	describe('when the app gets smaller and bigger again', () => {
		before(async () => {
			await resizeWindowTo(BIG_WINDOW);
			await showWindows();
		});

		after(() => resizeWindowTo(BIG_WINDOW));

		it('keeps each window in its place and with its size, and saves nothing', async () => {
			await resizeWindowTo(SMALL_WINDOW);

			assert.deepEqual(await places(), SAVED);
			assert.deepEqual(await savedPlaces(), SAVED);
		});

		it('has everything where it was when the app is big again', async () => {
			await resizeWindowTo(BIG_WINDOW);

			assert.deepEqual(await places(), SAVED);
			assert.deepEqual(await savedPlaces(), SAVED);
		});
	});

	describe('the focus on a control outside a small app', () => {
		let workspaceBefore: Place;

		before(async () => {
			await resizeWindowTo(BIG_WINDOW);
			await showWindows();
			await resizeWindowTo(SMALL_WINDOW);
			workspaceBefore = await workspacePlace();
		});

		after(() => resizeWindowTo(BIG_WINDOW));

		it('leaves every window in its place when Tab goes there', async () => {
			for (let presses = 0; (await focusedWindow()) !== 'far'; presses++) {
				assert.ok(presses < MOST_TAB_PRESSES, 'Tab never got to the window outside the app');
				await app.ui.press(KEYS.tab);
				assert.deepEqual(await places(), SAVED);
				assert.deepEqual(await workspacePlace(), workspaceBefore);
			}
		});

		it('leaves every window in its place when the focus goes there by code', async () => {
			await run(
				`document.activeElement.blur();
				document.querySelector('[data-window-id="edge"] button').focus();
				return null;`
			);

			assert.equal(await focusedWindow(), 'edge');
			assert.deepEqual(await places(), SAVED);
			assert.deepEqual(await workspacePlace(), workspaceBefore);
		});
	});

	describe('a window that sticks out of the app', () => {
		before(async () => {
			await resizeWindowTo(BIG_WINDOW);
			await showWindows();
		});

		it('does not jump when its title bar is taken hold of, and follows the pointer from there', async () => {
			const start = (await places()).edge;
			const grab = await onScreen(start, 100, 14);

			await app.ui.drag(grab, { x: grab.x - 40, y: grab.y + 30 });

			await waitUntil('the window to have followed the pointer', async () => {
				const { edge } = await places();
				return Math.abs(edge.x - (start.x - 40)) <= 1 && Math.abs(edge.y - (start.y + 30)) <= 1;
			});
			assert.deepEqual((await places()).edge.width, start.width);
			await waitUntil('the new place to be saved', async () => {
				const saved = (await savedPlaces()).edge as Place;
				return Math.abs(saved.x - (start.x - 40)) <= 1;
			});
		});

		it('does not jump when its bottom edge is dragged', async () => {
			const start = (await places()).edge;
			const grab = await onScreen(start, 100, start.height - 4);

			await app.ui.drag(grab, { x: grab.x, y: grab.y + 30 });

			await waitUntil('the window to have grown', async () => {
				const { edge } = await places();
				return Math.abs(edge.height - (start.height + 30)) <= 1;
			});
			const { edge } = await places();
			assert.equal(edge.x, start.x);
			assert.equal(edge.y, start.y);
			assert.equal(edge.width, start.width);
		});
	});

	describe('the View menu entry Bring windows into view, in a small app', () => {
		before(async () => {
			await resizeWindowTo(BIG_WINDOW);
			await showWindows();
			await resizeWindowTo(SMALL_WINDOW);
		});

		after(() => resizeWindowTo(BIG_WINDOW));

		it('moves the windows whose title bar is outside back inside, and leaves the others where they are', async () => {
			await app.ui.click(VIEW_TITLE);
			await waitUntil('the menu entry', async () => {
				await app.ui.click(BRING_ITEM);
				return true;
			});

			const workspace = await workspaceSize();
			const found = await waitUntil('the windows to be brought back', async () => {
				const current = await places();
				return isInside(current.edge, workspace) && isInside(current.far, workspace) && current;
			});
			assert.deepEqual(found.inside, SAVED.inside);
			assert.deepEqual(found.partly, SAVED.partly);
			assert.equal(found.edge.width, SAVED.edge.width);
			assert.equal(found.far.height, SAVED.far.height);
			assert.equal(found.edge.y, SAVED.edge.y);
			assert.equal(found.far.y, SAVED.far.y);
		});

		it('saves the new places, and the windows stay there when the app is big again', async () => {
			const small = await places();
			await waitUntil(
				'the new places to be saved',
				async () => (await savedPlaces()).far.x === small.far.x
			);
			assert.deepEqual(await savedPlaces(), small);

			await resizeWindowTo(BIG_WINDOW);

			assert.deepEqual(await places(), small);
			assert.deepEqual(await savedPlaces(), small);
		});
	});
});
