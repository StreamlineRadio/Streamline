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

async function loadModel(...instances: ModuleInstance[]) {
	layoutActive.mockResolvedValue(layoutOf(...instances));
	const model = new WindowModel();
	await model.load();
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
		layoutUpdateInstance.mockReset();
		layoutUpdateInstance.mockResolvedValue(undefined);
	});

	describe('load', () => {
		it('shows the module windows of the active layout', async () => {
			const model = await modelWith(instance('a'), instance('b'));

			expect(model.windows.map((entry) => entry.id)).toEqual(['a', 'b']);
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

			it('stays inside the viewport', async () => {
				const model = await snappingModel();

				model.moveBy('a', 5000, 5000, true);

				expect(windowOf(model, 'a')).toMatchObject({ x: 700, y: 400 });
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

		it('keeps a change of another setting that was made while the failed save ran', async () => {
			const model = await modelWith(instance('a'));
			let failFirstSave: (error: Error) => void = () => {};
			layoutUpdateInstance.mockReturnValueOnce(
				new Promise((_resolve, reject) => (failFirstSave = reject))
			);
			layoutUpdateInstance.mockResolvedValueOnce(undefined);

			const firstSave = model.saveSettings(['a'], { askBeforeRemoving: false });
			await model.saveSettings(['a'], { showTips: true });
			failFirstSave(new Error('no IPC'));
			await expect(firstSave).rejects.toThrow('no IPC');

			expect(JSON.parse(windowOf(model, 'a').settingsJson)).toEqual({ showTips: true });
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
});
