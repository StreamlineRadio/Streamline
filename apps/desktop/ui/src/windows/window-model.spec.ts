import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Layout, ModuleInstance } from '../lib/bindings';
import { WindowModel } from './window-model.svelte';

const { layoutActive, layoutUpdateInstance } = vi.hoisted(() => ({
	layoutActive: vi.fn(),
	layoutUpdateInstance: vi.fn()
}));

vi.mock('../lib/bindings', () => ({ commands: { layoutActive, layoutUpdateInstance } }));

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
	return { id: 'main', name: 'Main', isActive: true, createdAt: 0, updatedAt: 0, instances };
}

async function modelWith(...instances: ModuleInstance[]) {
	layoutActive.mockResolvedValue(layoutOf(...instances));
	const model = new WindowModel();
	await model.load();
	return model;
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
		layoutUpdateInstance.mockReset();
		layoutUpdateInstance.mockResolvedValue(undefined);
	});

	describe('load', () => {
		it('shows the module windows of the active layout', async () => {
			const model = await modelWith(instance('a'), instance('b'));

			expect(model.windows.map((entry) => entry.id)).toEqual(['a', 'b']);
		});

		it('has no windows on a first run, when there is no active layout', async () => {
			layoutActive.mockResolvedValue(null);
			const model = new WindowModel();

			await model.load();

			expect(model.windows).toEqual([]);
		});
	});

	describe('rectOf', () => {
		it('gives the saved geometry as long as the viewport is not measured', async () => {
			const model = await modelWith(instance('a', { x: 5000, y: 5000 }));

			expect(model.rectOf(windowOf(model, 'a'))).toEqual({
				x: 5000,
				y: 5000,
				width: 300,
				height: 200
			});
		});

		it('keeps a window that was saved outside the viewport inside it', async () => {
			const model = await modelWith(instance('a', { x: 900, y: 500 }));
			model.viewport = { width: 1000, height: 600 };

			expect(model.rectOf(windowOf(model, 'a'))).toEqual({
				x: 700,
				y: 400,
				width: 300,
				height: 200
			});
		});

		it('does not change the saved geometry when it fits a smaller viewport', async () => {
			const model = await modelWith(instance('a', { x: 900, y: 500 }));
			model.viewport = { width: 1000, height: 600 };

			expect(windowOf(model, 'a')).toMatchObject({ x: 900, y: 500 });
		});
	});

	describe('moveBy', () => {
		it('moves the window by the distance the pointer moved', async () => {
			const model = await modelWith(instance('a'));

			model.moveBy('a', 25, -10);

			expect(windowOf(model, 'a')).toMatchObject({ x: 125, y: 40, width: 300, height: 200 });
		});

		it('stops at the edges of the viewport', async () => {
			const model = await modelWith(instance('a'));
			model.viewport = { width: 1000, height: 600 };

			model.moveBy('a', 5000, 5000);
			expect(windowOf(model, 'a')).toMatchObject({ x: 700, y: 400 });

			model.moveBy('a', -5000, -5000);
			expect(windowOf(model, 'a')).toMatchObject({ x: 0, y: 0 });
		});

		it('starts from where the window is shown, not from where it was saved', async () => {
			const model = await modelWith(instance('a', { x: 900, y: 500 }));
			model.viewport = { width: 1000, height: 600 };

			model.moveBy('a', -10, -10);

			expect(windowOf(model, 'a')).toMatchObject({ x: 690, y: 390 });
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

		it('saves the geometry as shown when the saved one was outside the viewport', async () => {
			const model = await modelWith(instance('a', { x: 900, y: 500 }));
			model.viewport = { width: 1000, height: 600 };

			model.saveGeometry('a');

			expect(layoutUpdateInstance).toHaveBeenCalledWith('a', {
				x: 700,
				y: 400,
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

		it('puts the later window in front when z-indexes are equal, as the browser paints it', async () => {
			const model = await modelWith(instance('a', { zIndex: 2 }), instance('b', { zIndex: 2 }));

			expect(model.frontId).toBe('b');
		});

		it('brings a window in front of all the others and saves its z-index', async () => {
			const model = await modelWith(
				instance('a', { zIndex: 3 }),
				instance('b', { zIndex: 7 }),
				instance('c', { zIndex: 5 })
			);

			model.bringToFront('a');

			expect(windowOf(model, 'a').zIndex).toBe(8);
			expect(model.frontId).toBe('a');
			expect(layoutUpdateInstance).toHaveBeenCalledExactlyOnceWith('a', { zIndex: 8 });
		});

		it('does nothing for the window that is already in front', async () => {
			const model = await modelWith(instance('a', { zIndex: 3 }), instance('b', { zIndex: 7 }));

			model.bringToFront('b');

			expect(windowOf(model, 'b').zIndex).toBe(7);
			expect(layoutUpdateInstance).not.toHaveBeenCalled();
		});

		it('lifts the earlier of two windows that share the highest z-index', async () => {
			const model = await modelWith(instance('a', { zIndex: 2 }), instance('b', { zIndex: 2 }));

			model.bringToFront('a');

			expect(windowOf(model, 'a').zIndex).toBe(3);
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
});
