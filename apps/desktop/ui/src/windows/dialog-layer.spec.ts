import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ModuleInstance } from '../lib/bindings';
import { DialogLayer } from './dialog-layer.svelte';
import type { Rect, Size } from './geometry';
import { WindowModel } from './window-model.svelte';

vi.mock('../lib/bindings', () => ({
	commands: { layoutUpdateInstance: vi.fn(() => Promise.resolve()) }
}));

function moduleWindow(id: string, zIndex: number, rect: Partial<Rect> = {}): ModuleInstance {
	return {
		id,
		moduleId: 'deck',
		title: id,
		x: 100,
		y: 100,
		width: 300,
		height: 200,
		zIndex,
		minimized: false,
		settingsJson: '{}',
		...rect
	};
}

describe('DialogLayer', () => {
	let model: WindowModel;
	let layer: DialogLayer;
	/** What is in each window, which a dialog blocks. */
	let contents: Record<string, HTMLElement>;

	beforeEach(() => {
		model = new WindowModel();
		model.viewport = { width: 1000, height: 600 };
		model.windows = [
			moduleWindow('a', 1),
			moduleWindow('b', 2, { x: 600, y: 300, width: 200, height: 150 })
		];
		contents = { a: document.createElement('div'), b: document.createElement('div') };
		layer = new DialogLayer(model);
	});

	/** Opens a dialog as `Modal` does. The browser gives its size once it is drawn. */
	function open(windowId: string, size: Size = { width: 200, height: 100 }) {
		const element = document.createElement('div');
		const takeOut = layer.open(windowId, element, contents[windowId]);
		const dialog = layer.dialogs[layer.dialogs.length - 1];
		layer.resize(dialog, size);
		return { dialog, element, takeOut };
	}

	describe('where a dialog opens', () => {
		it('is centred over its window', () => {
			const { dialog } = open('a');

			expect(layer.rectOf(dialog)).toEqual({ x: 150, y: 150, width: 200, height: 100 });
		});

		it('is on whole pixels, so its text stays sharp', () => {
			const { dialog } = open('a', { width: 201, height: 101 });

			expect(layer.rectOf(dialog)).toMatchObject({ x: 150, y: 150 });
		});

		it('is centred over the title bar of a minimized window', () => {
			model.windows[0].minimized = true;

			const { dialog } = open('a');

			expect(layer.rectOf(dialog)).toMatchObject({ x: 150, y: 67 });
		});

		it('is centred over the dialog of its window below it, also after that was dragged', () => {
			const below = open('a', { width: 400, height: 300 });
			layer.moveBy(below.dialog, 200, 100);

			const top = open('a');

			expect(layer.rectOf(below.dialog)).toMatchObject({ x: 250, y: 150 });
			expect(layer.rectOf(top.dialog)).toMatchObject({ x: 350, y: 250 });
		});

		it.each([
			['the left', { x: -90, y: 200 }, { x: 0, y: 225 }],
			['the top', { x: 300, y: -90 }, { x: 250, y: 0 }],
			['the right', { x: 940, y: 200 }, { x: 700, y: 225 }],
			['the bottom', { x: 300, y: 560 }, { x: 250, y: 500 }]
		])('is moved inside the workspace at %s', (_edge, place, expected) => {
			model.windows = [moduleWindow('a', 1, { ...place, width: 200, height: 150 })];

			const { dialog } = open('a', { width: 300, height: 100 });

			expect(layer.rectOf(dialog)).toMatchObject(expected);
		});

		it('is the top left corner when the workspace is smaller than the dialog', () => {
			model.viewport = { width: 150, height: 80 };

			const { dialog } = open('a');

			expect(layer.rectOf(dialog)).toMatchObject({ x: 0, y: 0 });
		});
	});

	describe('where an open dialog stays', () => {
		it('is the same top left corner when its content grows or shrinks', () => {
			const { dialog } = open('a');

			layer.resize(dialog, { width: 200, height: 180 });
			expect(layer.rectOf(dialog)).toEqual({ x: 150, y: 150, width: 200, height: 180 });

			layer.resize(dialog, { width: 200, height: 60 });
			expect(layer.rectOf(dialog)).toEqual({ x: 150, y: 150, width: 200, height: 60 });
		});

		it('is inside the workspace when its content grows past the bottom', () => {
			const { dialog } = open('b');
			expect(layer.rectOf(dialog)).toMatchObject({ x: 600, y: 325 });

			layer.resize(dialog, { width: 200, height: 400 });

			expect(layer.rectOf(dialog)).toMatchObject({ x: 600, y: 200 });
		});

		it('is where it was when the app gets small and then as big again', () => {
			const { dialog } = open('b');

			model.viewport = { width: 500, height: 300 };
			expect(layer.rectOf(dialog)).toMatchObject({ x: 300, y: 200 });

			model.viewport = { width: 1000, height: 600 };
			expect(layer.rectOf(dialog)).toMatchObject({ x: 600, y: 325 });
		});

		it('is where it was dragged to, from where it showed', () => {
			const { dialog } = open('b');
			model.viewport = { width: 500, height: 300 };

			layer.moveBy(dialog, -20, -30);
			layer.moveBy(dialog, -5, 0);

			expect(layer.rectOf(dialog)).toMatchObject({ x: 275, y: 170 });
			model.viewport = { width: 1000, height: 600 };
			expect(layer.rectOf(dialog)).toMatchObject({ x: 275, y: 170 });
		});

		it('is not changed by a dialog that closes', () => {
			const a = open('a');
			const b = open('b');

			a.takeOut();

			expect(layer.dialogs.map(({ windowId }) => windowId)).toEqual(['b']);
			expect(layer.rectOf(b.dialog)).toMatchObject({ x: 600, y: 325 });
		});
	});

	describe('which dialog is in front', () => {
		it('is that of the window in front, and above every window and guide line', () => {
			const a = open('a');
			const b = open('b');
			const guides = model.windows.length + 1;

			expect(layer.zIndexOf(a.dialog)).toBeGreaterThan(guides);
			expect(layer.zIndexOf(b.dialog)).toBeGreaterThan(layer.zIndexOf(a.dialog));

			model.bringToFront('a');

			expect(layer.zIndexOf(a.dialog)).toBeGreaterThan(layer.zIndexOf(b.dialog));
			expect(layer.zIndexOf(b.dialog)).toBeGreaterThan(guides);
		});
	});

	describe('what a dialog blocks', () => {
		it('is what is in its own window, until it closes', () => {
			const { takeOut } = open('a');

			expect(layer.has('a')).toBe(true);
			expect(layer.has('b')).toBe(false);
			expect(contents.a).toHaveAttribute('inert');
			expect(contents.b).not.toHaveAttribute('inert');

			takeOut();

			expect(layer.has('a')).toBe(false);
			expect(contents.a).not.toHaveAttribute('inert');
		});

		it('is also the dialog of its window below it', () => {
			const below = open('a');
			const top = open('a');
			const other = open('b');

			expect(below.element).toHaveAttribute('inert');
			expect(layer.isTop(below.dialog)).toBe(false);
			expect(top.element).not.toHaveAttribute('inert');
			expect(other.element).not.toHaveAttribute('inert');

			top.takeOut();

			expect(below.element).not.toHaveAttribute('inert');
			expect(layer.isTop(below.dialog)).toBe(true);
			expect(contents.a).toHaveAttribute('inert');
		});

		it('stays blocked when the lower of two dialogs closes first', () => {
			const below = open('a');
			const top = open('a');

			below.takeOut();
			expect(contents.a).toHaveAttribute('inert');
			expect(top.element).not.toHaveAttribute('inert');

			top.takeOut();
			expect(contents.a).not.toHaveAttribute('inert');
		});
	});

	it('takes the dialog out of the page at once, so the focus can go back in the window', () => {
		const { element, takeOut } = open('a');
		document.body.append(element);

		takeOut();

		expect(element.isConnected).toBe(false);
	});

	it('puts the focus on the top dialog of a window', () => {
		open('a');
		const { element } = open('a');
		element.tabIndex = -1;
		document.body.append(element);

		layer.focusTop('a');

		expect(element).toHaveFocus();
		element.remove();
	});
});
