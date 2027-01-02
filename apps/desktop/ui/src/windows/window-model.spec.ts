import { SvelteSet } from 'svelte/reactivity';
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from 'vitest';
import type { Layout, ModuleInstance } from '../lib/bindings';
import type { Rect } from './geometry';
import { WindowModel } from './window-model.svelte';

const {
	layoutActive,
	layoutSave,
	layoutAddInstance,
	layoutList,
	layoutRemoveInstance,
	layoutRenameInstance,
	layoutSwitch,
	layoutUpdateInstance,
	settingsSet,
	windowDefaults,
	windowDefaultsMerge
} = vi.hoisted(() => ({
	layoutActive: vi.fn(),
	layoutSave: vi.fn(),
	layoutAddInstance: vi.fn(),
	layoutList: vi.fn(),
	layoutRemoveInstance: vi.fn(),
	layoutRenameInstance: vi.fn(),
	layoutSwitch: vi.fn(),
	layoutUpdateInstance: vi.fn(),
	settingsSet: vi.fn(),
	windowDefaults: vi.fn(),
	windowDefaultsMerge: vi.fn()
}));

vi.mock('../lib/bindings', () => ({
	commands: {
		layoutActive,
		layoutSave,
		layoutAddInstance,
		layoutList,
		layoutRemoveInstance,
		layoutRenameInstance,
		layoutSwitch,
		layoutUpdateInstance,
		settingsSet,
		windowDefaults,
		windowDefaultsMerge
	}
}));

function instance(id: string, overrides: Partial<ModuleInstance> = {}): ModuleInstance {
	return {
		id,
		moduleId: 'deck',
		title: `Window ${id}`,
		x: 100,
		y: 50,
		width: 300,
		height: 200,
		zIndex: 1,
		minimized: false,
		settingsJson: '{}',
		...overrides
	};
}

function layoutOf(...instances: ModuleInstance[]): Layout {
	return {
		id: 'main',
		name: 'Main',
		isActive: true,
		createdAt: 0,
		updatedAt: 0,
		instances,
		routing: { buses: [], nodes: [], edges: [], manualPorts: [] }
	};
}

async function loadModel(...instances: ModuleInstance[]) {
	layoutActive.mockResolvedValue(layoutOf(...instances));
	const model = new WindowModel();
	await model.load();
	return model;
}

async function modelWithDefaults(defaults: Record<string, string>, ...instances: ModuleInstance[]) {
	windowDefaults.mockResolvedValue(defaults);
	const model = await loadModel(...instances);
	layoutUpdateInstance.mockClear();
	return model;
}

async function modelWith(...instances: ModuleInstance[]) {
	const model = await loadModel(...instances);
	layoutUpdateInstance.mockClear();
	return model;
}

function zIndexes(model: WindowModel) {
	return Object.fromEntries(model.windows.map((entry) => [entry.id, entry.zIndex]));
}

function windowOf(model: WindowModel, id: string) {
	const found = model.windows.find((candidate) => candidate.id === id);
	if (!found) throw new Error(`no window ${id}`);
	return found;
}

describe('WindowModel', () => {
	afterEach(() => {
		vi.restoreAllMocks();
	});

	beforeEach(() => {
		layoutActive.mockReset();
		layoutAddInstance.mockReset();
		layoutList.mockReset();
		layoutList.mockResolvedValue([]);
		layoutRemoveInstance.mockReset();
		layoutRemoveInstance.mockResolvedValue(null);
		layoutRenameInstance.mockReset();
		layoutSwitch.mockReset();
		layoutUpdateInstance.mockReset();
		layoutUpdateInstance.mockResolvedValue(undefined);
		settingsSet.mockReset();
		settingsSet.mockResolvedValue(null);
		windowDefaults.mockReset();
		windowDefaults.mockResolvedValue({});
		windowDefaultsMerge.mockReset();
		windowDefaultsMerge.mockResolvedValue(null);
	});

	describe('load', () => {
		it('shows the module windows of the active layout', async () => {
			const model = await modelWith(instance('a'), instance('b'));

			expect(model.windows.map((entry) => entry.id)).toEqual(['a', 'b']);
		});

		it('loads the defaults of the modules together with the windows', async () => {
			const model = await modelWithDefaults({ library: '{"showTips":true}' }, instance('a'));

			expect(model.windowDefaults).toEqual({ library: '{"showTips":true}' });
			expect(model.defaultsOf('library')).toBe('{"showTips":true}');
			expect(model.defaultsOf('deck')).toBe('{}');
		});

		it('shows no window until it has the defaults, so a window never shows a standard value that then changes', async () => {
			let answer: (defaults: Record<string, string>) => void = () => {};
			windowDefaults.mockReturnValue(new Promise((resolve) => (answer = resolve)));
			layoutActive.mockResolvedValue(layoutOf(instance('a')));
			const model = new WindowModel();

			const loading = model.load();
			await Promise.resolve();
			expect(model.windows).toEqual([]);
			answer({ deck: '{"showTips":true}' });
			await loading;

			expect(model.windows.map((entry) => entry.id)).toEqual(['a']);
			expect(model.defaultsOf('deck')).toBe('{"showTips":true}');
		});

		it('still shows the windows, and warns, when the defaults cannot be loaded', async () => {
			const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
			windowDefaults.mockRejectedValue(new Error('no IPC'));

			const model = await loadModel(instance('a'));

			expect(model.windows.map((entry) => entry.id)).toEqual(['a']);
			expect(model.defaultsOf('deck')).toBe('{}');
			expect(warn).toHaveBeenCalledOnce();
		});

		it('renumbers the z-indexes to 1..n and keeps the stacking order', async () => {
			const model = await loadModel(
				instance('a', { zIndex: 3 }),
				instance('b', { zIndex: 7 }),
				instance('c', { zIndex: 5 })
			);

			expect(zIndexes(model)).toEqual({ a: 1, b: 3, c: 2 });
		});

		it('fixes a huge z-index from an imported layout', async () => {
			const model = await loadModel(
				instance('a', { zIndex: 2147483647 }),
				instance('b', { zIndex: 5 })
			);

			expect(zIndexes(model)).toEqual({ a: 2, b: 1 });
		});

		it('keeps the later window on top when z-indexes are equal, as the browser paints them', async () => {
			const model = await loadModel(instance('a', { zIndex: 4 }), instance('b', { zIndex: 4 }));

			expect(zIndexes(model)).toEqual({ a: 1, b: 2 });
		});

		it('saves the z-indexes that changed, and only those', async () => {
			await loadModel(
				instance('a', { zIndex: 1 }),
				instance('b', { zIndex: 5 }),
				instance('c', { zIndex: 2 })
			);

			expect(layoutUpdateInstance).toHaveBeenCalledExactlyOnceWith('b', { zIndex: 3 });
		});

		it('saves nothing when the z-indexes already are 1..n', async () => {
			await loadModel(instance('a', { zIndex: 1 }), instance('b', { zIndex: 2 }));

			expect(layoutUpdateInstance).not.toHaveBeenCalled();
		});

		it('has no windows on a first run, when there is no active layout', async () => {
			layoutActive.mockResolvedValue(null);
			const model = new WindowModel();

			await model.load();

			expect(model.windows).toEqual([]);
		});
	});

	describe('switchLayout', () => {
		const summary = (id: string, isActive: boolean) => ({
			id,
			name: id,
			isActive,
			createdAt: 0,
			updatedAt: 0
		});
		const ids = (model: WindowModel) => model.windows.map(({ id }) => id);
		/** The layout `main` is open with the window `a`, and `other` has the window `b`. */
		const modelWithTwoLayouts = async (
			isReady?: (moduleWindow: ModuleInstance) => boolean,
			isShown = () => true
		) => {
			layoutList.mockResolvedValue([summary('main', true), summary('other', false)]);
			layoutActive.mockResolvedValue(layoutOf(instance('a')));
			const model = new WindowModel(isShown, isReady);
			await model.load();
			layoutActive.mockResolvedValue({ ...layoutOf(instance('b')), id: 'other' });
			layoutList.mockResolvedValue([summary('main', false), summary('other', true)]);
			return model;
		};

		it('keeps the windows until the other layout has taken over, and then has its own', async () => {
			const model = await modelWithTwoLayouts();
			let answer: (switched: boolean) => void = () => {};
			layoutSwitch.mockReturnValue(new Promise((resolve) => (answer = resolve)));

			const switching = model.switchLayout('other');
			await Promise.resolve();
			expect(layoutSwitch).toHaveBeenCalledExactlyOnceWith('other');
			expect(ids(model)).toEqual(['a']);
			answer(true);
			await switching;

			expect(ids(model)).toEqual(['b']);
			expect(model.layouts.map(({ isActive }) => isActive)).toEqual([false, true]);
		});

		it('keeps the windows until the new ones are ready', async () => {
			const ready = new SvelteSet<string>();
			const model = await modelWithTwoLayouts((moduleWindow) => ready.has(moduleWindow.id));
			layoutSwitch.mockResolvedValue(true);

			const switching = model.switchLayout('other');
			await vi.waitFor(() => expect(layoutActive).toHaveBeenCalledTimes(2));
			await new Promise((resolve) => setTimeout(resolve, 20));
			expect(ids(model)).toEqual(['a']);
			expect(model.layouts[0].isActive).toBe(true);
			ready.add('b');
			await switching;

			expect(ids(model)).toEqual(['b']);
		});

		it('has the new windows after a second when they never get ready', async () => {
			const model = await modelWithTwoLayouts(() => false);
			layoutSwitch.mockResolvedValue(true);
			vi.useFakeTimers();
			onTestFinished(() => void vi.useRealTimers());

			const switching = model.switchLayout('other');
			await vi.advanceTimersByTimeAsync(900);
			expect(ids(model)).toEqual(['a']);
			await vi.advanceTimersByTimeAsync(200);
			await switching;

			expect(ids(model)).toEqual(['b']);
		});

		it('does not wait for a window that is not on screen', async () => {
			const model = await modelWithTwoLayouts(
				() => false,
				() => false
			);
			layoutSwitch.mockResolvedValue(true);

			await model.switchLayout('other');

			expect(ids(model)).toEqual(['b']);
		}, 500);

		it('keeps everything as it is when the user says no', async () => {
			const model = await modelWithTwoLayouts();
			layoutSwitch.mockResolvedValue(false);

			await model.switchLayout('other');

			expect(ids(model)).toEqual(['a']);
			expect(model.layouts.map(({ isActive }) => isActive)).toEqual([true, false]);
		});

		it('shows the layout that is open after a switch that failed, and warns', async () => {
			const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
			const model = await modelWithTwoLayouts();
			layoutSwitch.mockRejectedValue(new Error('the disk is full'));

			await model.switchLayout('other');

			expect(ids(model)).toEqual(['b']);
			expect(warn).toHaveBeenCalledOnce();
		});

		it('adds a window that was asked for meanwhile to the layout that took over', async () => {
			const model = await modelWithTwoLayouts();
			let answer: (switched: boolean) => void = () => {};
			layoutSwitch.mockReturnValue(new Promise((resolve) => (answer = resolve)));
			layoutAddInstance.mockResolvedValue(instance('c', { zIndex: 2 }));

			const switching = model.switchLayout('other');
			const adding = model.add('deck', { width: 300, height: 200 });
			await Promise.resolve();
			expect(layoutAddInstance).not.toHaveBeenCalled();
			answer(true);
			await Promise.all([switching, adding]);

			expect(ids(model)).toEqual(['b', 'c']);
		});

		it('keeps the place of a window that is still dragged when the other layout takes over', async () => {
			const model = await modelWithTwoLayouts();
			let answer: (switched: boolean) => void = () => {};
			layoutSwitch.mockReturnValue(new Promise((resolve) => (answer = resolve)));

			const switching = model.switchLayout('other');
			await Promise.resolve();
			model.moveBy('a', 30, 10);
			answer(true);
			await switching;

			const place = { x: 130, y: 60, width: 300, height: 200 };
			expect(layoutUpdateInstance).toHaveBeenCalledExactlyOnceWith('a', place);
			model.moveBy('a', 5, 5);
			model.endGesture('a');
			expect(layoutUpdateInstance).toHaveBeenCalledOnce();
		});

		it('goes to the last of two layouts that were picked quickly', async () => {
			const model = await modelWithTwoLayouts();
			layoutSwitch.mockResolvedValue(true);

			await Promise.all([model.switchLayout('other'), model.switchLayout('main')]);

			expect(layoutSwitch.mock.calls).toEqual([['other'], ['main']]);
		});

		it('still shows the windows, and warns, when the list cannot be loaded', async () => {
			const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
			layoutList.mockRejectedValue(new Error('no IPC'));

			const model = await loadModel(instance('a'));

			expect(ids(model)).toEqual(['a']);
			expect(model.layouts).toEqual([]);
			expect(warn).toHaveBeenCalledOnce();
		});
	});

	describe('the size of the viewport', () => {
		it('gives the saved geometry as long as the viewport is not measured', async () => {
			const model = await modelWith(instance('a', { x: 5000, y: 5000 }));

			expect(model.rectOf(windowOf(model, 'a'))).toEqual({
				x: 5000,
				y: 5000,
				width: 300,
				height: 200
			});
		});

		it('leaves a window that was saved outside the viewport where it is', async () => {
			const model = await modelWith(instance('a', { x: 900, y: 500 }));
			model.viewport = { width: 1000, height: 600 };

			expect(model.rectOf(windowOf(model, 'a'))).toEqual({
				x: 900,
				y: 500,
				width: 300,
				height: 200
			});
		});

		it('keeps every window in its place and size when the viewport shrinks, and when it grows again', async () => {
			const model = await modelWith(
				instance('a', { x: 600, y: 300 }),
				instance('b', { x: 10, y: 20, width: 800, height: 500 })
			);
			const places = () => model.windows.map((entry) => model.rectOf(entry));
			model.viewport = { width: 1000, height: 600 };
			const before = places();

			model.viewport = { width: 400, height: 200 };
			expect(places()).toEqual(before);

			model.viewport = { width: 1000, height: 600 };
			expect(places()).toEqual(before);
		});

		it('saves nothing when the viewport changes', async () => {
			const model = await modelWith(instance('a', { x: 600, y: 300 }));

			model.viewport = { width: 1000, height: 600 };
			model.viewport = { width: 400, height: 200 };
			model.viewport = { width: 1000, height: 600 };

			expect(layoutUpdateInstance).not.toHaveBeenCalled();
		});
	});

	describe('moveBy', () => {
		it('moves the window by the distance the pointer moved', async () => {
			const model = await modelWith(instance('a'));

			model.moveBy('a', 25, -10);

			expect(windowOf(model, 'a')).toMatchObject({ x: 125, y: 40, width: 300, height: 200 });
		});

		it('moves a window that sticks out of the viewport from where it is, without a jump', async () => {
			const model = await modelWith(instance('a', { x: 900, y: 500 }));
			model.viewport = { width: 1000, height: 600 };

			model.moveBy('a', -10, -10);

			expect(windowOf(model, 'a')).toMatchObject({ x: 890, y: 490, width: 300, height: 200 });
		});

		it('leaves the other windows alone', async () => {
			const model = await modelWith(instance('a'), instance('b'));

			model.moveBy('a', 25, 25);

			expect(windowOf(model, 'b')).toMatchObject({ x: 100, y: 50 });
		});

		it('does nothing for a window that is not there', async () => {
			const model = await modelWith(instance('a'));

			model.moveBy('gone', 25, 25);

			expect(windowOf(model, 'a')).toMatchObject({ x: 100, y: 50 });
		});

		it('does not save until the drag ends', async () => {
			const model = await modelWith(instance('a'));

			model.moveBy('a', 25, 25);

			expect(layoutUpdateInstance).not.toHaveBeenCalled();
		});
	});

	describe('resizeBy', () => {
		it('grows the window from its right and bottom edge', async () => {
			const model = await modelWith(instance('a'));

			model.resizeBy('a', { x: 0, y: 0, width: 40, height: 30 });

			expect(windowOf(model, 'a')).toMatchObject({ x: 100, y: 50, width: 340, height: 230 });
		});

		it('moves the window along when its left edge is dragged', async () => {
			const model = await modelWith(instance('a'));

			model.resizeBy('a', { x: -40, y: 0, width: 40, height: 0 });

			expect(windowOf(model, 'a')).toMatchObject({ x: 60, y: 50, width: 340, height: 200 });
		});

		it('does nothing for a window that is not there', async () => {
			const model = await modelWith(instance('a'));

			model.resizeBy('gone', { x: 0, y: 0, width: 40, height: 30 });

			expect(windowOf(model, 'a')).toMatchObject({ width: 300, height: 200 });
		});
	});

	describe('snapping', () => {
		const rightEdge = { left: false, right: true, bottom: false };
		const leftEdge = { left: true, right: false, bottom: false };
		const bottomEdge = { left: false, right: false, bottom: true };

		async function snappingModel() {
			const model = await modelWith(
				instance('a', { x: 100, y: 56 }),
				instance('b', { x: 500, y: 400 })
			);
			model.viewport = { width: 1000, height: 600 };
			return model;
		}

		describe('while moving', () => {
			it('snaps the window to the edge of another window', async () => {
				const model = await snappingModel();

				model.moveBy('a', 97, 0, true);

				expect(windowOf(model, 'a')).toMatchObject({ x: 200, y: 56 });
			});

			it('snaps the window to the edge of the workspace', async () => {
				const model = await snappingModel();

				model.moveBy('a', -96, 0, true);

				expect(windowOf(model, 'a').x).toBe(0);
			});

			it('snaps the window to the grid', async () => {
				const model = await snappingModel();

				model.moveBy('a', 1, 1, true);

				expect(windowOf(model, 'a')).toMatchObject({ x: 104, y: 56 });
			});

			it('does not snap when snapping is not asked for', async () => {
				const model = await snappingModel();

				model.moveBy('a', 97, 0);

				expect(windowOf(model, 'a').x).toBe(197);
			});

			it('does not snap before the viewport is measured', async () => {
				const model = await modelWith(instance('a', { x: 100, y: 56 }));

				model.moveBy('a', 3, 3, true);

				expect(windowOf(model, 'a')).toMatchObject({ x: 103, y: 59 });
			});

			it('does not snap to its own edges', async () => {
				const model = await modelWith(instance('a', { x: 100, y: 56 }));
				model.viewport = { width: 1000, height: 600 };

				model.moveBy('a', 3, 0, true);

				expect(windowOf(model, 'a').x).toBe(104);
			});

			it('follows the pointer, not the snapped position, so the window lets go of the edge', async () => {
				const model = await snappingModel();

				model.moveBy('a', 97, 0, true);
				model.moveBy('a', 4, 0, true);
				expect(windowOf(model, 'a').x).toBe(200);

				model.moveBy('a', 10, 0, true);
				expect(windowOf(model, 'a').x).toBe(208);
			});

			it('goes to where the pointer is when the bypass key is pressed during the drag', async () => {
				const model = await snappingModel();
				model.moveBy('a', 97, 0, true);

				model.moveBy('a', 4, 0, false);

				expect(windowOf(model, 'a').x).toBe(201);
			});

			it('snaps again when the bypass key is released during the drag', async () => {
				const model = await snappingModel();
				model.moveBy('a', 94, 0, false);

				model.moveBy('a', 3, 0, true);

				expect(windowOf(model, 'a').x).toBe(200);
			});

			it('starts a new drag from where the window is shown', async () => {
				const model = await snappingModel();
				model.moveBy('a', 97, 0, true);
				model.endGesture('a');

				model.moveBy('a', 10, 0);

				expect(windowOf(model, 'a').x).toBe(210);
			});

			it('shows a guide along the edge it snapped to, until the drag ends', async () => {
				const model = await snappingModel();

				model.moveBy('a', 97, 0, true);
				expect(model.guides).toContainEqual({ orientation: 'vertical', position: 500 });

				model.endGesture('a');
				expect(model.guides).toEqual([]);
			});

			it('shows no guide while the bypass key is held', async () => {
				const model = await snappingModel();
				model.moveBy('a', 97, 0, true);

				model.moveBy('a', 1, 0, false);

				expect(model.guides).toEqual([]);
			});
		});

		describe('while resizing', () => {
			it('snaps the right edge to the edge of another window', async () => {
				const model = await snappingModel();

				model.resizeBy('a', { x: 0, y: 0, width: 97, height: 0 }, rightEdge);

				expect(windowOf(model, 'a')).toMatchObject({ x: 100, width: 400 });
			});

			it('snaps the left edge to the edge of the workspace and keeps the right edge', async () => {
				const model = await snappingModel();

				model.resizeBy('a', { x: -96, y: 0, width: 96, height: 0 }, leftEdge);

				expect(windowOf(model, 'a')).toMatchObject({ x: 0, width: 400 });
			});

			it('snaps the bottom edge to the grid', async () => {
				const model = await snappingModel();

				model.resizeBy('a', { x: 0, y: 0, width: 0, height: 3 }, bottomEdge);

				expect(windowOf(model, 'a')).toMatchObject({ y: 56, height: 200 });
			});

			it('leaves the edges that are not dragged alone', async () => {
				const model = await modelWith(instance('a', { x: 101, y: 57, width: 301, height: 201 }));
				model.viewport = { width: 1000, height: 600 };

				model.resizeBy('a', { x: 0, y: 0, width: 0, height: 0 }, rightEdge);

				expect(windowOf(model, 'a')).toMatchObject({ x: 101, y: 57, height: 201 });
			});

			it('does not snap without the edges being dragged', async () => {
				const model = await snappingModel();

				model.resizeBy('a', { x: 0, y: 0, width: 97, height: 0 });

				expect(windowOf(model, 'a').width).toBe(397);
			});

			it('follows the pointer, not the snapped size, so the edge lets go', async () => {
				const model = await snappingModel();

				model.resizeBy('a', { x: 0, y: 0, width: 97, height: 0 }, rightEdge);
				model.resizeBy('a', { x: 0, y: 0, width: 4, height: 0 }, rightEdge);
				expect(windowOf(model, 'a').width).toBe(400);

				model.resizeBy('a', { x: 0, y: 0, width: 16, height: 0 }, rightEdge);
				expect(windowOf(model, 'a').width).toBe(420);
			});

			it('does not snap before the viewport is measured', async () => {
				const model = await modelWith(instance('a', { x: 100, y: 56 }));

				model.resizeBy('a', { x: 0, y: 0, width: 3, height: 0 }, rightEdge);

				expect(windowOf(model, 'a').width).toBe(303);
			});

			it('keeps the minimum size', async () => {
				const model = await modelWith(instance('a', { x: 3, y: 56, width: 200, height: 150 }));
				model.viewport = { width: 1000, height: 600 };

				model.resizeBy('a', { x: 0, y: 0, width: 0, height: 0 }, rightEdge);

				expect(windowOf(model, 'a').width).toBe(205);
			});

			it('shows a guide along the edge it snapped to, until the resize ends', async () => {
				const model = await snappingModel();

				model.resizeBy('a', { x: 0, y: 0, width: 97, height: 0 }, rightEdge);
				expect(model.guides).toContainEqual({ orientation: 'vertical', position: 500 });

				model.endGesture('a');
				expect(model.guides).toEqual([]);
			});
		});
	});

	describe('endGesture', () => {
		it('saves where the window is', async () => {
			const model = await modelWith(instance('a'));
			model.moveBy('a', 25, 25);

			model.endGesture('a');

			expect(layoutUpdateInstance).toHaveBeenCalledExactlyOnceWith('a', {
				x: 125,
				y: 75,
				width: 300,
				height: 200
			});
		});
	});

	describe('saveGeometry', () => {
		it('saves where the window is, as plain numbers', async () => {
			const model = await modelWith(instance('a'));
			model.moveBy('a', 25, 25);
			model.resizeBy('a', { x: 0, y: 0, width: 40, height: 30 });

			model.saveGeometry('a');

			expect(layoutUpdateInstance).toHaveBeenCalledExactlyOnceWith('a', {
				x: 125,
				y: 75,
				width: 340,
				height: 230
			});
		});

		it('saves a geometry that is outside the viewport as it is', async () => {
			const model = await modelWith(instance('a', { x: 900, y: 500 }));
			model.viewport = { width: 1000, height: 600 };

			model.saveGeometry('a');

			expect(layoutUpdateInstance).toHaveBeenCalledWith('a', {
				x: 900,
				y: 500,
				width: 300,
				height: 200
			});
		});

		it('saves nothing for a window that is not there', async () => {
			const model = await modelWith(instance('a'));

			model.saveGeometry('gone');

			expect(layoutUpdateInstance).not.toHaveBeenCalled();
		});

		it('warns in the console when Rust does not save the geometry', async () => {
			const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
			layoutUpdateInstance.mockRejectedValue(new Error('ipc failed'));
			const model = await modelWith(instance('a'));

			model.saveGeometry('a');

			await vi.waitFor(() =>
				expect(warn).toHaveBeenCalledWith(
					'cannot save the window geometry',
					new Error('ipc failed')
				)
			);
		});
	});

	describe('saveSettings', () => {
		it('merges a change into the settings of the window and saves them', async () => {
			const model = await modelWith(instance('a', { settingsJson: '{"folderId":"pop"}' }));

			await model.saveSettings(['a'], { askBeforeRemoving: false });

			expect(JSON.parse(windowOf(model, 'a').settingsJson)).toEqual({
				folderId: 'pop',
				askBeforeRemoving: false
			});
			expect(layoutUpdateInstance).toHaveBeenCalledExactlyOnceWith('a', {
				settingsJson: windowOf(model, 'a').settingsJson
			});
		});

		it('changes the settings of every window it is given, and no other window', async () => {
			const model = await modelWith(instance('a'), instance('b'), instance('c'));

			await model.saveSettings(['a', 'b'], { askBeforeRemoving: false });

			expect(JSON.parse(windowOf(model, 'a').settingsJson)).toEqual({ askBeforeRemoving: false });
			expect(JSON.parse(windowOf(model, 'b').settingsJson)).toEqual({ askBeforeRemoving: false });
			expect(windowOf(model, 'c').settingsJson).toBe('{}');
			expect(layoutUpdateInstance.mock.calls.map(([instanceId]) => instanceId)).toEqual(['a', 'b']);
		});

		it('shows the change before the save is done', async () => {
			const model = await modelWith(instance('a'));
			layoutUpdateInstance.mockReturnValue(new Promise(() => {}));

			void model.saveSettings(['a'], { askBeforeRemoving: false });

			expect(JSON.parse(windowOf(model, 'a').settingsJson)).toEqual({ askBeforeRemoving: false });
		});

		it('does not touch the geometry of the window in the same save', async () => {
			const model = await modelWith(instance('a'));

			await model.saveSettings(['a'], { askBeforeRemoving: false });

			expect(Object.keys(layoutUpdateInstance.mock.calls[0][1])).toEqual(['settingsJson']);
		});

		it('puts a setting back to what it was when the save fails, and says so', async () => {
			const model = await modelWith(
				instance('a', { settingsJson: '{"askBeforeRemoving":true,"folderId":"pop"}' })
			);
			layoutUpdateInstance.mockRejectedValue(new Error('no IPC'));

			await expect(model.saveSettings(['a'], { askBeforeRemoving: false })).rejects.toThrow(
				'no IPC'
			);

			expect(JSON.parse(windowOf(model, 'a').settingsJson)).toEqual({
				askBeforeRemoving: true,
				folderId: 'pop'
			});
		});

		it('removes a setting the window had not saved when the save of it fails', async () => {
			const model = await modelWith(instance('a'));
			layoutUpdateInstance.mockRejectedValue(new Error('no IPC'));

			await expect(model.saveSettings(['a'], { askBeforeRemoving: false })).rejects.toThrow();

			expect(JSON.parse(windowOf(model, 'a').settingsJson)).toEqual({});
		});

		describe('saves that overlap', () => {
			// Rust answers in order, and what it saved last is what a restart brings back.
			const disk: Record<string, string> = {};

			/** The next call to Rust waits for the answer that the test gives, and then writes to the disk. */
			function unansweredSave() {
				let answer: { succeed: () => void; fail: () => void } = { succeed() {}, fail() {} };
				const gate = new Promise<void>((resolve, reject) => {
					answer = { succeed: resolve, fail: () => reject(new Error('no IPC')) };
				});
				layoutUpdateInstance.mockImplementationOnce(
					async (instanceId: string, patch: { settingsJson: string }) => {
						await gate;
						disk[instanceId] = patch.settingsJson;
					}
				);
				return answer;
			}

			function sentSettings(callIndex: number) {
				return JSON.parse(layoutUpdateInstance.mock.calls[callIndex][1].settingsJson);
			}

			beforeEach(() => {
				for (const instanceId of Object.keys(disk)) delete disk[instanceId];
				layoutUpdateInstance.mockImplementation(
					async (instanceId: string, patch: { settingsJson: string }) => {
						disk[instanceId] = patch.settingsJson;
					}
				);
			});

			it('sends the next save of a window only after the one before has answered', async () => {
				const model = await modelWith(instance('a'));
				const first = unansweredSave();

				const firstSave = model.saveSettings(['a'], { askBeforeRemoving: false });
				const secondSave = model.saveSettings(['a'], { showTips: true });
				await Promise.resolve();

				expect(layoutUpdateInstance).toHaveBeenCalledTimes(1);

				first.succeed();
				await Promise.all([firstSave, secondSave]);

				expect(layoutUpdateInstance).toHaveBeenCalledTimes(2);
			});

			it('sends the change of the save before it when that worked', async () => {
				const model = await modelWith(instance('a'));
				const first = unansweredSave();

				const firstSave = model.saveSettings(['a'], { askBeforeRemoving: false });
				const secondSave = model.saveSettings(['a'], { showTips: true });
				first.succeed();
				await Promise.all([firstSave, secondSave]);

				expect(sentSettings(1)).toEqual({ askBeforeRemoving: false, showTips: true });
			});

			it('sends the next save without the change of the save before it when that failed', async () => {
				const model = await modelWith(instance('a'));
				const first = unansweredSave();

				const firstSave = model.saveSettings(['a'], { askBeforeRemoving: false });
				const secondSave = model.saveSettings(['a'], { showTips: true });
				first.fail();
				await expect(firstSave).rejects.toThrow('no IPC');
				await secondSave;

				expect(sentSettings(1)).toEqual({ showTips: true });
			});

			it('leaves on disk what the window shows once the answers are in, also when the first save fails', async () => {
				const model = await modelWith(instance('a', { settingsJson: '{"folderId":"pop"}' }));
				const first = unansweredSave();

				const firstSave = model.saveSettings(['a'], { askBeforeRemoving: false });
				const secondSave = model.saveSettings(['a'], { showTips: true });
				first.fail();
				await expect(firstSave).rejects.toThrow('no IPC');
				await secondSave;

				expect(JSON.parse(disk.a)).toEqual({ folderId: 'pop', showTips: true });
				expect(JSON.parse(windowOf(model, 'a').settingsJson)).toEqual(JSON.parse(disk.a));
			});

			it('leaves on disk what the window shows once the answers are in, also when the second save fails', async () => {
				const model = await modelWith(instance('a'));
				const first = unansweredSave();
				layoutUpdateInstance.mockRejectedValueOnce(new Error('no IPC'));

				const firstSave = model.saveSettings(['a'], { askBeforeRemoving: false });
				const secondSave = model.saveSettings(['a'], { showTips: true });
				first.succeed();
				await firstSave;
				await expect(secondSave).rejects.toThrow('no IPC');

				expect(JSON.parse(windowOf(model, 'a').settingsJson)).toEqual({ askBeforeRemoving: false });
				expect(JSON.parse(disk.a)).toEqual({ askBeforeRemoving: false });
			});

			it('sends a third save without the change of a second one that failed, and with the first', async () => {
				const model = await modelWith(instance('a'));
				layoutUpdateInstance.mockResolvedValueOnce(undefined);
				layoutUpdateInstance.mockRejectedValueOnce(new Error('no IPC'));

				const saves = [
					model.saveSettings(['a'], { askBeforeRemoving: false }),
					model.saveSettings(['a'], { showTips: true }),
					model.saveSettings(['a'], { folderId: 'pop' })
				];
				const answers = await Promise.allSettled(saves);

				expect(answers.map(({ status }) => status)).toEqual(['fulfilled', 'rejected', 'fulfilled']);
				expect(sentSettings(2)).toEqual({ askBeforeRemoving: false, folderId: 'pop' });
				expect(JSON.parse(disk.a)).toEqual(JSON.parse(windowOf(model, 'a').settingsJson));
			});

			it('puts back a change the same way when an apply to the window overlaps a switch in it', async () => {
				const model = await modelWith(instance('a'), instance('b'));
				const switchSave = unansweredSave();

				const switchInB = model.saveSettings(['b'], { askBeforeRemoving: false });
				const applyFromA = model.saveSettings(['b'], { showTips: true });
				switchSave.fail();
				await expect(switchInB).rejects.toThrow('no IPC');
				await applyFromA;

				expect(JSON.parse(disk.b)).toEqual({ showTips: true });
				expect(JSON.parse(windowOf(model, 'b').settingsJson)).toEqual({ showTips: true });
			});

			it('shows a change at once while the save before it waits for its answer', async () => {
				const model = await modelWith(instance('a'));
				unansweredSave();

				void model.saveSettings(['a'], { askBeforeRemoving: false });
				void model.saveSettings(['a'], { showTips: true });

				expect(JSON.parse(windowOf(model, 'a').settingsJson)).toEqual({
					askBeforeRemoving: false,
					showTips: true
				});
			});

			it('keeps what a later save of the same setting asked for while the save before it fails', async () => {
				const model = await modelWith(
					instance('a', { settingsJson: '{"askBeforeRemoving":false}' })
				);
				const first = unansweredSave();
				const second = unansweredSave();

				const firstSave = model.saveSettings(['a'], { askBeforeRemoving: true });
				const secondSave = model.saveSettings(['a'], { askBeforeRemoving: false });
				const thirdSave = model.saveSettings(['a'], { askBeforeRemoving: true });
				first.fail();
				await expect(firstSave).rejects.toThrow('no IPC');

				expect(JSON.parse(windowOf(model, 'a').settingsJson)).toEqual({ askBeforeRemoving: true });

				second.succeed();
				await Promise.all([secondSave, thirdSave]);

				expect(JSON.parse(windowOf(model, 'a').settingsJson)).toEqual({ askBeforeRemoving: true });
				expect(JSON.parse(disk.a)).toEqual({ askBeforeRemoving: true });
			});

			it('ends with the window and what was sent saying the same after two saves of one setting fail in a row', async () => {
				const model = await modelWith(
					instance('a', { settingsJson: '{"askBeforeRemoving":false}' })
				);
				const first = unansweredSave();
				layoutUpdateInstance.mockRejectedValueOnce(new Error('no IPC'));

				const firstSave = model.saveSettings(['a'], { askBeforeRemoving: true });
				const secondSave = model.saveSettings(['a'], { askBeforeRemoving: false });
				first.fail();
				await expect(firstSave).rejects.toThrow('no IPC');
				await expect(secondSave).rejects.toThrow('no IPC');

				expect(sentSettings(1)).toEqual({ askBeforeRemoving: false });
				expect(JSON.parse(windowOf(model, 'a').settingsJson)).toEqual({ askBeforeRemoving: false });
			});

			it('does not make a window wait for a save of another window', async () => {
				const model = await modelWith(instance('a'), instance('b'));
				unansweredSave();

				void model.saveSettings(['a'], { askBeforeRemoving: false });
				await model.saveSettings(['b'], { askBeforeRemoving: false });

				expect(JSON.parse(disk.b)).toEqual({ askBeforeRemoving: false });
			});
		});

		it('puts back only the windows whose save failed, and still reports the failure', async () => {
			const model = await modelWith(instance('a'), instance('b'));
			layoutUpdateInstance.mockImplementation((instanceId: string) =>
				instanceId === 'a' ? Promise.reject(new Error('no IPC')) : Promise.resolve()
			);

			await expect(model.saveSettings(['a', 'b'], { askBeforeRemoving: false })).rejects.toThrow(
				'no IPC'
			);

			expect(windowOf(model, 'a').settingsJson).toBe('{}');
			expect(JSON.parse(windowOf(model, 'b').settingsJson)).toEqual({ askBeforeRemoving: false });
		});

		it('ignores a window that is not there any more', async () => {
			const model = await modelWith(instance('a'));

			await model.saveSettings(['gone'], { askBeforeRemoving: false });

			expect(layoutUpdateInstance).not.toHaveBeenCalled();
		});
	});

	describe('saveSingletonSetting', () => {
		const chosen = (model: WindowModel) => JSON.parse(model.singletonChoicesJson);

		/** The next call to settings_set waits for the answer that the test gives. */
		function unansweredSave() {
			let answer: { succeed: () => void; fail: () => void } = { succeed() {}, fail() {} };
			const gate = new Promise<null>((resolve, reject) => {
				answer = { succeed: () => resolve(null), fail: () => reject(new Error('no IPC')) };
			});
			settingsSet.mockImplementationOnce(() => gate);
			return answer;
		}

		it('saves the setting through the app settings, and not in a window', async () => {
			const model = await modelWith(instance('a'));

			await model.saveSingletonSetting('ui.snapWindows', false);

			expect(settingsSet).toHaveBeenCalledExactlyOnceWith('ui.snapWindows', false);
			expect(layoutUpdateInstance).not.toHaveBeenCalled();
		});

		it('shows the choice at once', async () => {
			const model = await modelWith();
			unansweredSave();

			void model.saveSingletonSetting('ui.snapWindows', false);

			expect(chosen(model)).toEqual({ 'ui.snapWindows': false });
		});

		it('keeps the choice after the answer, as the store may not have caught up yet', async () => {
			const model = await modelWith();

			await model.saveSingletonSetting('ui.snapWindows', false);

			expect(chosen(model)).toEqual({ 'ui.snapWindows': false });
		});

		it('sends the saves one at a time, so two quick toggles reach Rust in order', async () => {
			const model = await modelWith();
			const first = unansweredSave();

			const firstSave = model.saveSingletonSetting('ui.snapWindows', false);
			const secondSave = model.saveSingletonSetting('ui.snapWindows', true);
			await Promise.resolve();

			expect(settingsSet).toHaveBeenCalledTimes(1);

			first.succeed();
			await Promise.all([firstSave, secondSave]);

			expect(settingsSet.mock.calls).toEqual([
				['ui.snapWindows', false],
				['ui.snapWindows', true]
			]);
			expect(chosen(model)).toEqual({ 'ui.snapWindows': true });
		});

		it('does not show a choice that failed, so the setting shows what the app has', async () => {
			const model = await modelWith();
			settingsSet.mockRejectedValueOnce(new Error('no IPC'));

			await expect(model.saveSingletonSetting('ui.snapWindows', false)).rejects.toThrow('no IPC');

			expect(chosen(model)).toEqual({});
		});

		it('keeps what a later save of the setting asked for while the save before it fails', async () => {
			const model = await modelWith();
			const first = unansweredSave();
			const second = unansweredSave();

			const firstSave = model.saveSingletonSetting('ui.snapWindows', false);
			const secondSave = model.saveSingletonSetting('ui.snapWindows', true);
			const thirdSave = model.saveSingletonSetting('ui.snapWindows', false);
			first.fail();
			await expect(firstSave).rejects.toThrow('no IPC');

			expect(chosen(model)).toEqual({ 'ui.snapWindows': false });

			second.succeed();
			await Promise.all([secondSave, thirdSave]);

			expect(chosen(model)).toEqual({ 'ui.snapWindows': false });
			expect(settingsSet.mock.calls.at(-1)).toEqual(['ui.snapWindows', false]);
		});

		it('shows the last value that was saved when the next save fails, whatever the store shows', async () => {
			const model = await modelWith();
			await model.saveSingletonSetting('ui.snapWindows', false);
			settingsSet.mockRejectedValueOnce(new Error('no IPC'));

			await expect(model.saveSingletonSetting('ui.snapWindows', true)).rejects.toThrow('no IPC');

			expect(chosen(model)).toEqual({ 'ui.snapWindows': false });
		});

		it('forgets the choices when nothing waits for an answer, so the store shows through again', async () => {
			const model = await modelWith();
			await model.saveSingletonSetting('ui.snapWindows', false);

			model.forgetSingletonChoices();

			expect(chosen(model)).toEqual({});
		});

		it('keeps the choices while a save waits for its answer', async () => {
			const model = await modelWith();
			unansweredSave();
			void model.saveSingletonSetting('ui.snapWindows', false);

			model.forgetSingletonChoices();

			expect(chosen(model)).toEqual({ 'ui.snapWindows': false });
		});
	});

	describe('makeDefault', () => {
		const library = (id: string, settingsJson = '{}') =>
			instance(id, { moduleId: 'library', settingsJson });
		const saved = (instanceId: string) => {
			const call = layoutUpdateInstance.mock.calls
				.filter(([calledId, patch]) => calledId === instanceId && 'settingsJson' in patch)
				.at(-1);
			return call ? JSON.parse(call[1].settingsJson) : undefined;
		};
		const savedWindows = () =>
			layoutUpdateInstance.mock.calls
				.filter(([, patch]) => 'settingsJson' in patch)
				.map(([instanceId]) => instanceId);

		const switches = (...keys: string[]) => keys.map((key) => ({ key, label: key, value: false }));

		/** The next call to window_defaults_merge waits for the answer that the test gives. */
		function unansweredDefaults() {
			let answer: { succeed: () => void; fail: () => void } = { succeed() {}, fail() {} };
			const gate = new Promise<null>((resolve, reject) => {
				answer = { succeed: () => resolve(null), fail: () => reject(new Error('no IPC')) };
			});
			windowDefaultsMerge.mockImplementationOnce(() => gate);
			return answer;
		}

		it('makes the own values of the window the default of its module', async () => {
			const model = await modelWith(library('a', '{"showTips":true,"askBeforeRemoving":false}'));

			await model.makeDefault('a', switches('showTips', 'askBeforeRemoving'), false);

			expect(windowDefaultsMerge).toHaveBeenCalledExactlyOnceWith(
				'library',
				'{"showTips":true,"askBeforeRemoving":false}'
			);
			expect(JSON.parse(model.defaultsOf('library'))).toEqual({
				showTips: true,
				askBeforeRemoving: false
			});
		});

		it('takes the values off the window, which then follows the default, and keeps what else it saved', async () => {
			const model = await modelWith(library('a', '{"folderId":"pop","showTips":true}'));

			await model.makeDefault('a', switches('showTips'), false);

			expect(saved('a')).toEqual({ folderId: 'pop' });
			expect(JSON.parse(windowOf(model, 'a').settingsJson)).toEqual({ folderId: 'pop' });
		});

		it('shows the defaults the module has already with the one it changes, and sends only the change', async () => {
			const model = await modelWithDefaults(
				{ library: '{"showTips":false,"askBeforeRemoving":true}' },
				library('a', '{"showTips":true}')
			);

			await model.makeDefault('a', switches('showTips'), false);

			expect(JSON.parse(model.defaultsOf('library'))).toEqual({
				showTips: true,
				askBeforeRemoving: true
			});
			expect(windowDefaultsMerge).toHaveBeenCalledExactlyOnceWith('library', '{"showTips":true}');
		});

		it('sends only the keys it changes when the defaults could not be read, so none that are stored are lost', async () => {
			vi.spyOn(console, 'warn').mockImplementation(() => {});
			windowDefaults.mockRejectedValue(new Error('no IPC'));
			const model = await modelWith(library('a', '{"showTips":true,"askBeforeRemoving":false}'));

			await model.makeDefault('a', switches('showTips'), false);

			expect(model.defaultsOf('library')).toBe('{"showTips":true}');
			expect(windowDefaultsMerge).toHaveBeenCalledExactlyOnceWith('library', '{"showTips":true}');
		});

		it('leaves the other windows of the module alone, also those with their own value', async () => {
			const model = await modelWith(
				library('a', '{"showTips":true}'),
				library('b', '{"showTips":false}'),
				library('c')
			);

			await model.makeDefault('a', switches('showTips'), false);

			expect(savedWindows()).toEqual(['a']);
			expect(windowOf(model, 'b').settingsJson).toBe('{"showTips":false}');
		});

		it('takes only the settings it is asked for', async () => {
			const model = await modelWith(library('a', '{"showTips":true,"askBeforeRemoving":false}'));

			await model.makeDefault('a', switches('showTips'), false);

			expect(JSON.parse(windowDefaultsMerge.mock.calls[0][1])).toEqual({ showTips: true });
			expect(saved('a')).toEqual({ askBeforeRemoving: false });
		});

		it('saves nothing when the window has no value of its own for those settings', async () => {
			const model = await modelWith(library('a', '{"folderId":"pop"}'), library('b'));

			await model.makeDefault('a', switches('showTips'), false);

			expect(windowDefaultsMerge).not.toHaveBeenCalled();
			expect(layoutUpdateInstance).not.toHaveBeenCalled();
		});

		/** As after an update of a module, which narrowed what a setting takes. */
		it('does not make a value the default that its setting no longer takes', async () => {
			const volume = {
				kind: 'number' as const,
				key: 'volume',
				label: 'Volume',
				value: 0,
				minimum: 0,
				maximum: 10,
				step: 1
			};
			const model = await modelWithDefaults(
				{ library: '{"volume":5}' },
				library('a', '{"volume":50,"showTips":true}')
			);

			await model.makeDefault('a', [volume, ...switches('showTips')], false);

			expect(windowDefaultsMerge).toHaveBeenCalledExactlyOnceWith('library', '{"showTips":true}');
			expect(JSON.parse(model.defaultsOf('library'))).toEqual({ volume: 5, showTips: true });
		});

		it('makes a number and an empty text the default too', async () => {
			const volume = {
				kind: 'number' as const,
				key: 'volume',
				label: 'Volume',
				value: 3,
				minimum: 0,
				maximum: 10,
				step: 1
			};
			const greeting = {
				kind: 'text' as const,
				key: 'greeting',
				label: 'Greeting',
				value: 'Hi',
				maxLength: 5
			};
			const model = await modelWith(
				library('a', '{"volume":0,"greeting":""}'),
				library('b', '{"volume":2}')
			);

			await model.makeDefault('a', [volume, greeting], true);

			expect(JSON.parse(model.defaultsOf('library'))).toEqual({ volume: 0, greeting: '' });
			expect(saved('a')).toEqual({});
			expect(saved('b')).toEqual({});
		});

		/** A later update of the module may take the old value again, and it would be back then. */
		it('takes a value that its setting no longer takes off every window, with "every window"', async () => {
			const volume = {
				kind: 'number' as const,
				key: 'volume',
				label: 'Volume',
				value: 0,
				minimum: 0,
				maximum: 60,
				step: 1
			};
			const model = await modelWith(
				library('a', '{"volume":30,"showTips":"no","folderId":"pop"}'),
				library('b', '{"volume":99}'),
				library('c', '{"folderId":"rock"}')
			);

			await model.makeDefault('a', [volume, ...switches('showTips')], true);

			expect(windowDefaultsMerge).toHaveBeenCalledExactlyOnceWith('library', '{"volume":30}');
			expect(saved('a')).toEqual({ folderId: 'pop' });
			expect(saved('b')).toEqual({});
			expect(savedWindows()).not.toContain('c');
		});

		it('takes a list and an object that no setting takes off the window it is asked from too', async () => {
			const model = await modelWith(
				library('a', '{"showTips":[true],"askBeforeRemoving":{"a":1}}')
			);

			await model.makeDefault('a', switches('showTips', 'askBeforeRemoving'), true);

			expect(saved('a')).toEqual({});
		});

		it('takes such a value off also when no window has one that fits', async () => {
			const model = await modelWith(
				library('a', '{"showTips":"no"}'),
				library('b', '{"showTips":1}')
			);

			await model.makeDefault('a', switches('showTips'), true);

			expect(windowDefaultsMerge).not.toHaveBeenCalled();
			expect(saved('a')).toEqual({});
			expect(saved('b')).toEqual({});
		});

		it('shows the new default at once, before Rust has answered', async () => {
			const model = await modelWith(library('a', '{"showTips":true}'));
			unansweredDefaults();

			void model.makeDefault('a', switches('showTips'), false);

			expect(JSON.parse(model.defaultsOf('library'))).toEqual({ showTips: true });
		});

		it('keeps the own value of the window until the default is saved', async () => {
			const model = await modelWith(library('a', '{"showTips":true}'));
			const answer = unansweredDefaults();

			const making = model.makeDefault('a', switches('showTips'), false);
			await Promise.resolve();

			expect(layoutUpdateInstance).not.toHaveBeenCalled();
			expect(windowOf(model, 'a').settingsJson).toBe('{"showTips":true}');
			answer.succeed();
			await making;
			expect(saved('a')).toEqual({});
		});

		it('puts the default back and leaves every window alone when the default cannot be saved', async () => {
			const model = await modelWithDefaults(
				{ library: '{"askBeforeRemoving":true}' },
				library('a', '{"showTips":true}'),
				library('b', '{"showTips":false}')
			);
			windowDefaultsMerge.mockRejectedValueOnce(new Error('no IPC'));

			await expect(model.makeDefault('a', switches('showTips'), true)).rejects.toThrow('no IPC');

			expect(JSON.parse(model.defaultsOf('library'))).toEqual({ askBeforeRemoving: true });
			expect(layoutUpdateInstance).not.toHaveBeenCalled();
			expect(windowOf(model, 'a').settingsJson).toBe('{"showTips":true}');
			expect(windowOf(model, 'b').settingsJson).toBe('{"showTips":false}');
		});

		it('sends two defaults saves of a module one at a time, in order', async () => {
			const model = await modelWith(library('a', '{"showTips":true,"askBeforeRemoving":false}'));
			const first = unansweredDefaults();

			const firstMaking = model.makeDefault('a', switches('showTips'), false);
			const secondMaking = model.makeDefault('a', switches('askBeforeRemoving'), false);
			await Promise.resolve();
			expect(windowDefaultsMerge).toHaveBeenCalledTimes(1);
			first.succeed();
			await Promise.all([firstMaking, secondMaking]);

			expect(windowDefaultsMerge.mock.calls.map(([, json]) => JSON.parse(json))).toEqual([
				{ showTips: true },
				{ askBeforeRemoving: false }
			]);
			expect(JSON.parse(model.defaultsOf('library'))).toEqual({
				showTips: true,
				askBeforeRemoving: false
			});
		});

		describe('a change to the window while the default is saved', () => {
			it('keeps the value the window got meanwhile, and the default is the value that was saved', async () => {
				const model = await modelWith(library('a', '{"showTips":true}'));
				const answer = unansweredDefaults();

				const making = model.makeDefault('a', switches('showTips'), false);
				await model.saveSettings(['a'], { showTips: false });
				answer.succeed();
				await making;

				expect(JSON.parse(windowOf(model, 'a').settingsJson)).toEqual({ showTips: false });
				expect(JSON.parse(model.defaultsOf('library'))).toEqual({ showTips: true });
			});

			it('resets the settings that did not change, and only those', async () => {
				const model = await modelWith(
					library('a', '{"showTips":true,"askBeforeRemoving":false,"folderId":"pop"}')
				);
				const answer = unansweredDefaults();

				const making = model.makeDefault('a', switches('showTips', 'askBeforeRemoving'), false);
				await model.saveSettings(['a'], { showTips: false });
				answer.succeed();
				await making;

				expect(JSON.parse(windowOf(model, 'a').settingsJson)).toEqual({
					showTips: false,
					folderId: 'pop'
				});
				expect(saved('a')).toEqual({ showTips: false, folderId: 'pop' });
			});

			it('does not save the window again when every setting changed or went already', async () => {
				const model = await modelWith(library('a', '{"showTips":true,"askBeforeRemoving":false}'));
				const answer = unansweredDefaults();

				const making = model.makeDefault('a', switches('showTips', 'askBeforeRemoving'), false);
				await model.saveSettings(['a'], { showTips: false, askBeforeRemoving: undefined });
				layoutUpdateInstance.mockClear();
				answer.succeed();
				await making;

				expect(layoutUpdateInstance).not.toHaveBeenCalled();
				expect(JSON.parse(windowOf(model, 'a').settingsJson)).toEqual({ showTips: false });
			});

			it('counts a value that was changed and changed back as the same', async () => {
				const model = await modelWith(library('a', '{"showTips":true}'));
				const answer = unansweredDefaults();

				const making = model.makeDefault('a', switches('showTips'), false);
				await model.saveSettings(['a'], { showTips: false });
				await model.saveSettings(['a'], { showTips: true });
				answer.succeed();
				await making;

				expect(JSON.parse(windowOf(model, 'a').settingsJson)).toEqual({});
			});
		});

		describe('for all windows', () => {
			it('resets the other windows of the module that have their own value, and no others', async () => {
				const model = await modelWith(
					library('a', '{"showTips":true}'),
					library('b', '{"showTips":false,"folderId":"rock"}'),
					library('c'),
					instance('d', { moduleId: 'deck', settingsJson: '{"showTips":false}' })
				);

				await model.makeDefault('a', switches('showTips'), true);

				expect(saved('b')).toEqual({ folderId: 'rock' });
				expect([...savedWindows()].sort()).toEqual(['a', 'b']);
				expect(windowOf(model, 'd').settingsJson).toBe('{"showTips":false}');
			});

			it('also resets the other windows when the window has no value of its own, to the default as it is', async () => {
				const model = await modelWithDefaults(
					{ library: '{"showTips":true}' },
					library('a'),
					library('b', '{"showTips":false}')
				);

				await model.makeDefault('a', switches('showTips'), true);

				expect(windowDefaultsMerge).not.toHaveBeenCalled();
				expect(saved('b')).toEqual({});
				expect(savedWindows()).toEqual(['b']);
			});

			it('resets only the settings it is asked for in the other windows', async () => {
				const model = await modelWith(
					library('a', '{"showTips":true}'),
					library('b', '{"showTips":false,"askBeforeRemoving":false}')
				);

				await model.makeDefault('a', switches('showTips'), true);

				expect(saved('b')).toEqual({ askBeforeRemoving: false });
			});

			it('saves the default before it resets any window', async () => {
				const model = await modelWith(
					library('a', '{"showTips":true}'),
					library('b', '{"showTips":false}')
				);
				const order: string[] = [];
				windowDefaultsMerge.mockImplementation(async () => void order.push('default'));
				layoutUpdateInstance.mockImplementation(async (instanceId: string) => {
					order.push(instanceId);
				});

				await model.makeDefault('a', switches('showTips'), true);

				expect(order[0]).toBe('default');
				expect(order.slice(1).sort()).toEqual(['a', 'b']);
			});

			it('keeps the default, puts the own value back in the window that cannot be saved, and throws', async () => {
				vi.spyOn(console, 'warn').mockImplementation(() => {});
				const model = await modelWith(
					library('a', '{"showTips":true}'),
					library('b', '{"showTips":false}'),
					library('c', '{"showTips":false}')
				);
				layoutUpdateInstance.mockImplementation(async (instanceId: string) => {
					if (instanceId === 'b') throw new Error('no IPC');
				});

				await expect(model.makeDefault('a', switches('showTips'), true)).rejects.toThrow('no IPC');

				expect(JSON.parse(model.defaultsOf('library'))).toEqual({ showTips: true });
				expect(windowOf(model, 'b').settingsJson).toBe('{"showTips":false}');
				expect(windowOf(model, 'c').settingsJson).toBe('{}');
			});
		});
	});

	it('forgets the settings of a module that is gone, and of no other', async () => {
		const settingsJson = '{"x":3}';
		const model = await modelWithDefaults(
			{ 'com.a': '{"x":1}', 'com.b': '{"x":2}' },
			instance('a', { moduleId: 'com.a', settingsJson }),
			instance('b', { moduleId: 'com.b', settingsJson })
		);

		model.forgetSettings('com.a');

		expect(model.windows.map((moduleWindow) => moduleWindow.settingsJson)).toEqual([
			'{}',
			settingsJson
		]);
		expect([model.defaultsOf('com.a'), model.defaultsOf('com.b')]).toEqual(['{}', '{"x":2}']);
	});

	describe('bringIntoView', () => {
		async function smallAppWith(...instances: ModuleInstance[]) {
			const model = await modelWith(...instances);
			model.viewport = { width: 500, height: 300 };
			return model;
		}

		it('moves a window whose title bar is outside the viewport back inside, to the nearest place', async () => {
			const model = await smallAppWith(
				instance('right', { x: 600, y: 50 }),
				instance('under', { x: 100, y: 400 }),
				instance('far', { x: -2000, y: 5000 })
			);

			model.bringIntoView();

			expect(windowOf(model, 'right')).toMatchObject({ x: 200, y: 50, width: 300, height: 200 });
			expect(windowOf(model, 'under')).toMatchObject({ x: 100, y: 100, width: 300, height: 200 });
			expect(windowOf(model, 'far')).toMatchObject({ x: 0, y: 100, width: 300, height: 200 });
		});

		it('leaves the windows alone that are inside, and those that stick out but have a title bar to take hold of', async () => {
			const model = await smallAppWith(
				instance('inside', { x: 100, y: 50 }),
				instance('sticks-out', { x: 400, y: 250 })
			);

			model.bringIntoView();

			expect(windowOf(model, 'inside')).toMatchObject({ x: 100, y: 50 });
			expect(windowOf(model, 'sticks-out')).toMatchObject({ x: 400, y: 250 });
			expect(layoutUpdateInstance).not.toHaveBeenCalled();
		});

		it('saves the new place of each window it moved, and of no other', async () => {
			const model = await smallAppWith(
				instance('lost', { x: 900, y: 50 }),
				instance('found', { x: 100, y: 50 })
			);

			model.bringIntoView();

			expect(layoutUpdateInstance).toHaveBeenCalledExactlyOnceWith('lost', {
				x: 200,
				y: 50,
				width: 300,
				height: 200
			});
		});

		it('does not touch the order of the windows', async () => {
			const model = await smallAppWith(
				instance('a', { x: 900, y: 50, zIndex: 1 }),
				instance('b', { x: 100, y: 50, zIndex: 2 })
			);

			model.bringIntoView();

			expect(zIndexes(model)).toEqual({ a: 1, b: 2 });
		});

		it('has nothing left to do when it is used again', async () => {
			const model = await smallAppWith(instance('a', { x: 900, y: 50 }));
			model.bringIntoView();
			layoutUpdateInstance.mockClear();

			model.bringIntoView();

			expect(layoutUpdateInstance).not.toHaveBeenCalled();
		});

		it('does nothing before the viewport is measured', async () => {
			const model = await modelWith(instance('a', { x: 900, y: 50 }));

			model.bringIntoView();

			expect(windowOf(model, 'a')).toMatchObject({ x: 900, y: 50 });
			expect(layoutUpdateInstance).not.toHaveBeenCalled();
		});
	});

	describe('add', () => {
		const SIZE = { width: 480, height: 208 };

		/** Rust answers with the window as asked, in front of what it has. */
		function rustAdds(...ids: string[]) {
			for (const id of ids) {
				layoutAddInstance.mockImplementationOnce(async (moduleId: string, place: Rect) =>
					instance(id, { moduleId, title: '', zIndex: 9, ...place })
				);
			}
		}

		it('puts the window in the first free spot, on top, and leaves the others alone', async () => {
			const model = await modelWith(
				instance('a', { x: 16, y: 16, width: 480, height: 208, zIndex: 1 }),
				instance('b', { x: 16, y: 240, width: 480, height: 168, zIndex: 2 })
			);
			model.viewport = { width: 1024, height: 640 };
			const before = model.windows.map((moduleWindow) => ({ ...moduleWindow }));
			rustAdds('new');

			expect(await model.add('streamline.deck', SIZE)).toBe('new');

			const place = { x: 512, y: 16, ...SIZE };
			expect(layoutAddInstance).toHaveBeenCalledExactlyOnceWith('streamline.deck', place);
			expect(windowOf(model, 'new')).toMatchObject({ ...place, zIndex: 3 });
			expect(model.windows.slice(0, 2)).toEqual(before);
			expect(model.frontId).toBe('new');
		});

		it('saves its place in the order when that is not the one Rust gave it', async () => {
			const model = await modelWith(instance('a'));
			rustAdds('new');

			await model.add('streamline.deck', SIZE);

			expect(layoutUpdateInstance).toHaveBeenCalledExactlyOnceWith('new', { zIndex: 2 });
		});

		it('gives each of two that are added at once a spot of its own', async () => {
			const model = await modelWith();
			model.viewport = { width: 1000, height: 640 };
			rustAdds('first', 'second');

			await Promise.all([
				model.add('streamline.deck', SIZE),
				model.add('streamline.deck', { width: 472, height: 208 })
			]);

			expect(windowOf(model, 'first')).toMatchObject({ x: 16, y: 16, zIndex: 1 });
			expect(windowOf(model, 'second')).toMatchObject({ x: 512, y: 16, zIndex: 2 });
		});

		it('takes no account of a window that is away', async () => {
			layoutActive.mockResolvedValue(
				layoutOf(instance('hidden', { x: 16, y: 16, moduleId: 'library' }))
			);
			const model = new WindowModel(({ moduleId }) => moduleId !== 'library');
			await model.load();
			model.viewport = { width: 1000, height: 640 };
			rustAdds('new');

			await model.add('streamline.deck', SIZE);

			expect(windowOf(model, 'new')).toMatchObject({ x: 16, y: 16 });
		});

		it('waits for the windows that still load', async () => {
			let answer: (layout: Layout) => void = () => {};
			layoutActive.mockReturnValue(new Promise((resolve) => (answer = resolve)));
			const model = new WindowModel();
			rustAdds('new');

			const loading = model.load();
			const adding = model.add('streamline.deck', SIZE);
			await Promise.resolve();
			expect(layoutAddInstance).not.toHaveBeenCalled();
			answer(layoutOf(instance('a')));
			await Promise.all([loading, adding]);

			expect(model.windows.map(({ id }) => id)).toEqual(['a', 'new']);
		});

		it('still adds the next window after one that Rust refused', async () => {
			const model = await modelWith();
			layoutAddInstance.mockRejectedValueOnce(new Error('no IPC'));
			rustAdds('new');

			const refused = model.add('streamline.deck', SIZE);
			const added = model.add('streamline.deck', SIZE);

			await expect(refused).rejects.toThrow('no IPC');
			expect(await added).toBe('new');
			expect(model.windows.map(({ id }) => id)).toEqual(['new']);
		});
	});

	describe('remove', () => {
		it('takes the window away at once and leaves the others where they are', async () => {
			const model = await modelWith(
				instance('a', { zIndex: 1 }),
				instance('b', { zIndex: 2, x: 400 }),
				instance('c', { zIndex: 3, x: 700 })
			);
			const { x, y, width, height } = windowOf(model, 'c');

			model.remove('b');

			expect(layoutRemoveInstance).toHaveBeenCalledExactlyOnceWith('b');
			expect(zIndexes(model)).toEqual({ a: 1, c: 2 });
			expect(windowOf(model, 'c')).toMatchObject({ x, y, width, height });
		});

		it('warns in the console when Rust does not answer', async () => {
			const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
			layoutRemoveInstance.mockRejectedValue(new Error('no IPC'));
			const model = await modelWith(instance('a'));

			model.remove('a');

			await vi.waitFor(() => expect(warn).toHaveBeenCalledOnce());
			expect(model.windows).toEqual([]);
		});

		it('does nothing for a window that is not there', async () => {
			const model = await modelWith(instance('a'));

			model.remove('gone');

			expect(layoutRemoveInstance).not.toHaveBeenCalled();
		});
	});

	describe('rename', () => {
		it('shows the name at once, before Rust has answered, and then the one Rust made of it', async () => {
			const model = await modelWith(instance('a', { title: 'A' }), instance('b', { title: 'B' }));
			layoutRenameInstance.mockResolvedValue('Studio 1');

			const renaming = model.rename('a', ' Studio 1 ');

			expect(windowOf(model, 'a').title).toBe('Studio 1');
			await renaming;
			expect(layoutRenameInstance).toHaveBeenCalledExactlyOnceWith('a', 'Studio 1');
			expect(windowOf(model, 'a').title).toBe('Studio 1');
			expect(windowOf(model, 'b').title).toBe('B');
		});

		it('keeps the name of a Deck until Rust says which letter it gets instead', async () => {
			const model = await modelWith(instance('a', { title: 'Studio' }));
			layoutRenameInstance.mockResolvedValue('B');

			const renaming = model.rename('a', '  ');

			expect(windowOf(model, 'a').title).toBe('Studio');
			await renaming;
			expect(windowOf(model, 'a').title).toBe('B');
		});

		it('saves nothing when the name stays the same', async () => {
			const model = await modelWith(instance('a', { title: 'A' }));

			await model.rename('a', 'A ');

			expect(layoutRenameInstance).not.toHaveBeenCalled();
		});

		it('puts the name back, and warns, when Rust does not take it', async () => {
			const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
			layoutRenameInstance.mockRejectedValue(new Error('no IPC'));
			const model = await modelWith(instance('a', { title: 'A' }));

			await model.rename('a', 'Studio');

			expect(windowOf(model, 'a').title).toBe('A');
			expect(warn).toHaveBeenCalledOnce();
		});
	});

	describe('a minimized window', () => {
		const minimized = instance('a', { x: 100, y: 50, width: 300, height: 200, minimized: true });

		it('is only its title bar, in its own place, and as big as it was once it is restored', async () => {
			const model = await modelWith(
				instance('a', { x: 100, y: 50, width: 300, height: 200 }),
				instance('b')
			);
			const other = { ...windowOf(model, 'b') };

			model.setMinimized('a', true);

			expect(layoutUpdateInstance).toHaveBeenLastCalledWith('a', { minimized: true });
			expect(model.rectOf(windowOf(model, 'a'))).toEqual({ x: 100, y: 50, width: 300, height: 34 });

			model.setMinimized('a', false);

			expect(layoutUpdateInstance).toHaveBeenLastCalledWith('a', { minimized: false });
			expect(model.rectOf(windowOf(model, 'a'))).toEqual({
				x: 100,
				y: 50,
				width: 300,
				height: 200
			});
			expect(windowOf(model, 'b')).toEqual(other);
		});

		it('keeps the height it has when it is restored, also in what is saved, while it is moved', async () => {
			const model = await modelWith(minimized);

			model.moveBy('a', 20, 10);
			model.endGesture('a');

			const place = { x: 120, y: 60, width: 300, height: 200 };
			expect(windowOf(model, 'a')).toMatchObject(place);
			expect(layoutUpdateInstance).toHaveBeenCalledExactlyOnceWith('a', place);
		});

		it('is not resized', async () => {
			const model = await modelWith(minimized);

			model.resizeBy('a', { x: 0, y: 0, width: 40, height: 40 });

			expect(windowOf(model, 'a')).toMatchObject({ width: 300, height: 200 });
		});

		it('comes back into view as the title bar it is, and keeps its height', async () => {
			const model = await modelWith(instance('a', { y: 700, height: 200, minimized: true }));
			model.viewport = { width: 1000, height: 600 };

			model.bringIntoView();

			expect(windowOf(model, 'a')).toMatchObject({ y: 566, height: 200 });
			expect(layoutUpdateInstance).toHaveBeenCalledExactlyOnceWith(
				'a',
				expect.objectContaining({ y: 566, height: 200 })
			);
		});

		it('takes no more room from another window than its title bar', async () => {
			const model = await modelWith(
				instance('a', { x: 16, y: 16, width: 480, height: 400, minimized: true })
			);
			model.viewport = { width: 520, height: 600 };
			layoutAddInstance.mockImplementation(async (moduleId: string, place: Rect) =>
				instance('new', { moduleId, ...place })
			);

			await model.add('streamline.deck', { width: 480, height: 208 });

			expect(windowOf(model, 'new')).toMatchObject({ x: 16, y: 66 });
		});
	});

	describe('z-order', () => {
		it('has no front window without windows', () => {
			expect(new WindowModel().frontId).toBeUndefined();
		});

		it('puts the window with the highest z-index in front', async () => {
			const model = await modelWith(
				instance('a', { zIndex: 3 }),
				instance('b', { zIndex: 7 }),
				instance('c', { zIndex: 5 })
			);

			expect(model.frontId).toBe('b');
		});

		it('brings a window in front of all the others and keeps their order', async () => {
			const model = await modelWith(
				instance('a', { zIndex: 1 }),
				instance('b', { zIndex: 2 }),
				instance('c', { zIndex: 3 })
			);

			model.bringToFront('a');

			expect(zIndexes(model)).toEqual({ a: 3, b: 1, c: 2 });
			expect(model.frontId).toBe('a');
		});

		it('saves the z-index of every window that changed', async () => {
			const model = await modelWith(
				instance('a', { zIndex: 1 }),
				instance('b', { zIndex: 2 }),
				instance('c', { zIndex: 3 })
			);

			model.bringToFront('a');

			expect(layoutUpdateInstance).toHaveBeenCalledTimes(3);
			expect(layoutUpdateInstance).toHaveBeenCalledWith('a', { zIndex: 3 });
			expect(layoutUpdateInstance).toHaveBeenCalledWith('b', { zIndex: 1 });
			expect(layoutUpdateInstance).toHaveBeenCalledWith('c', { zIndex: 2 });
		});

		it('does not save a window whose z-index stays the same', async () => {
			const model = await modelWith(
				instance('a', { zIndex: 1 }),
				instance('b', { zIndex: 2 }),
				instance('c', { zIndex: 3 })
			);

			model.bringToFront('b');

			expect(zIndexes(model)).toEqual({ a: 1, b: 3, c: 2 });
			expect(layoutUpdateInstance).toHaveBeenCalledTimes(2);
			expect(layoutUpdateInstance).not.toHaveBeenCalledWith('a', expect.anything());
		});

		it('keeps the z-indexes at 1..n however often windows are raised', async () => {
			const model = await modelWith(
				instance('a', { zIndex: 1 }),
				instance('b', { zIndex: 2 }),
				instance('c', { zIndex: 3 })
			);

			for (const id of ['a', 'c', 'b', 'a', 'a', 'c', 'b', 'b', 'a']) model.bringToFront(id);

			expect(Object.values(zIndexes(model)).sort((first, second) => first - second)).toEqual([
				1, 2, 3
			]);
			expect(model.frontId).toBe('a');
		});

		it('does nothing for the window that is already in front', async () => {
			const model = await modelWith(instance('a', { zIndex: 1 }), instance('b', { zIndex: 2 }));

			model.bringToFront('b');

			expect(zIndexes(model)).toEqual({ a: 1, b: 2 });
			expect(layoutUpdateInstance).not.toHaveBeenCalled();
		});

		it('lifts the earlier of two windows that had the same z-index', async () => {
			const model = await modelWith(instance('a', { zIndex: 2 }), instance('b', { zIndex: 2 }));

			model.bringToFront('a');

			expect(zIndexes(model)).toEqual({ a: 2, b: 1 });
			expect(model.frontId).toBe('a');
		});

		it('does nothing for a window that is not there', async () => {
			const model = await modelWith(instance('a'));

			model.bringToFront('gone');

			expect(layoutUpdateInstance).not.toHaveBeenCalled();
		});

		it('warns in the console when Rust does not save the z-index', async () => {
			const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
			layoutUpdateInstance.mockRejectedValue(new Error('ipc failed'));
			const model = await modelWith(instance('a', { zIndex: 1 }), instance('b', { zIndex: 2 }));

			model.bringToFront('a');

			await vi.waitFor(() =>
				expect(warn).toHaveBeenCalledWith('cannot save the window order', new Error('ipc failed'))
			);
		});
	});

	describe('opening a window of a module', () => {
		const size = { width: 400, height: 300 };

		beforeEach(() => {
			layoutSave.mockClear();
			layoutAddInstance.mockImplementation(async (moduleId: string, place: Rect) =>
				instance('new', { moduleId, title: '', zIndex: 9, ...place })
			);
		});

		it('adds one in the middle, in front of the others', async () => {
			const model = await modelWith(instance('a', { zIndex: 1 }));
			model.viewport = { width: 1000, height: 600 };

			expect(await model.open('com.alice.jingles', size)).toBe('new');

			const place = { x: 300, y: 150, ...size };
			expect(layoutAddInstance).toHaveBeenCalledExactlyOnceWith('com.alice.jingles', place);
			expect(windowOf(model, 'new')).toMatchObject({ ...place, zIndex: 2 });
			expect(model.frontId).toBe('new');
			expect(windowOf(model, 'a').zIndex).toBe(1);
		});

		it('leaves the rest of the layout alone, which others can change at the same time', async () => {
			const model = await modelWith(instance('a'));

			await model.open('com.alice.jingles', size);

			expect(layoutActive).toHaveBeenCalledOnce();
			expect(layoutSave).not.toHaveBeenCalled();
		});

		it('keeps one that is larger than the workspace inside it', async () => {
			const model = await modelWith();
			model.viewport = { width: 320, height: 200 };

			await model.open('com.alice.jingles', size);

			expect(windowOf(model, 'new')).toMatchObject({ x: 0, y: 0, width: 320, height: 200 });
		});

		it('brings the one that is there to the front', async () => {
			const model = await modelWith(
				instance('a', { moduleId: 'com.alice.jingles', zIndex: 1 }),
				instance('b', { zIndex: 2 })
			);

			expect(await model.open('com.alice.jingles', size)).toBe('a');

			expect(model.frontId).toBe('a');
			expect(model.windows).toHaveLength(2);
			expect(layoutAddInstance).not.toHaveBeenCalled();
		});

		it('finds the one that is still being added', async () => {
			const model = await modelWith();

			const opened = await Promise.all([
				model.add('com.alice.jingles', size),
				model.open('com.alice.jingles', size),
				model.open('com.alice.jingles', size)
			]);

			expect(opened).toEqual(['new', 'new', 'new']);
			expect(layoutAddInstance).toHaveBeenCalledOnce();
		});

		it('adds none when it is not saved', async () => {
			const model = await modelWith();
			layoutAddInstance.mockRejectedValue(new Error('the disk is full'));

			await expect(model.open('com.alice.jingles', size)).rejects.toThrow('the disk is full');

			expect(model.windows).toEqual([]);
		});
	});
});
