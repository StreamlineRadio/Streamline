import { beforeEach, describe, expect, it, vi, type Mock } from 'vitest';
import { interactWindow } from './interact-window';

const { interactable, interact } = vi.hoisted(() => {
	const interactable = {
		draggable: vi.fn(),
		resizable: vi.fn(),
		unset: vi.fn()
	};
	interactable.draggable.mockReturnValue(interactable);
	interactable.resizable.mockReturnValue(interactable);
	const interact = Object.assign(
		vi.fn(() => interactable),
		{
			modifiers: {
				restrictRect: vi.fn((options) => ({ modifier: 'restrictRect', options })),
				restrictEdges: vi.fn((options) => ({ modifier: 'restrictEdges', options })),
				restrictSize: vi.fn((options) => ({ modifier: 'restrictSize', options }))
			}
		}
	);
	return { interactable, interact };
});

vi.mock('interactjs', () => ({ default: interact }));

function gestures(): { onMove: Mock; onResize: Mock; onEnd: Mock } {
	return { onMove: vi.fn(), onResize: vi.fn(), onEnd: vi.fn() };
}

function attach(handlers = gestures()) {
	const element = document.createElement('div');
	const cleanup = interactWindow(handlers)(element);
	return { element, handlers, cleanup };
}

function dragOptions() {
	return interactable.draggable.mock.calls[0][0];
}

function resizeOptions() {
	return interactable.resizable.mock.calls[0][0];
}

describe('interactWindow', () => {
	beforeEach(() => {
		interact.mockClear();
		interactable.draggable.mockClear();
		interactable.resizable.mockClear();
		interactable.unset.mockClear();
	});

	it('makes the element draggable and resizable', () => {
		const { element } = attach();

		expect(interact).toHaveBeenCalledWith(element);
		expect(interactable.draggable).toHaveBeenCalledOnce();
		expect(interactable.resizable).toHaveBeenCalledOnce();
	});

	it('drags only by the title bar', () => {
		attach();

		expect(dragOptions().allowFrom).toBe('[data-drag-handle]');
	});

	it('keeps a dragged window inside its parent', () => {
		attach();

		expect(dragOptions().modifiers).toEqual([
			{ modifier: 'restrictRect', options: { restriction: 'parent' } }
		]);
	});

	it('reports how far the window was dragged', () => {
		const { handlers } = attach();

		dragOptions().listeners.move({ dx: 12, dy: -4, ctrlKey: false, metaKey: false });

		expect(handlers.onMove).toHaveBeenCalledExactlyOnceWith(12, -4, false);
	});

	it.each(['ctrlKey', 'metaKey'])('reports that %s is held while dragging', (key) => {
		const { handlers } = attach();

		dragOptions().listeners.move({ dx: 12, dy: -4, ctrlKey: false, metaKey: false, [key]: true });

		expect(handlers.onMove).toHaveBeenCalledExactlyOnceWith(12, -4, true);
	});

	it('reports the end of a drag', () => {
		const { handlers } = attach();

		dragOptions().listeners.end();

		expect(handlers.onEnd).toHaveBeenCalledOnce();
	});

	it('resizes from the left, right and bottom edge, not the top, which is the title bar', () => {
		attach();

		expect(resizeOptions().edges).toEqual({ left: true, right: true, bottom: true, top: false });
	});

	it('grabs an edge from 8 px inside it', () => {
		attach();

		expect(resizeOptions().margin).toBe(8);
	});

	it('does not resize from inside a modal, which covers the window', () => {
		attach();

		expect(resizeOptions().ignoreFrom).toBe('[data-modal]');
	});

	it('keeps a resized window inside its parent and above a minimum size', () => {
		attach();

		expect(resizeOptions().modifiers).toEqual([
			{ modifier: 'restrictEdges', options: { outer: 'parent' } },
			{ modifier: 'restrictSize', options: { min: { width: 200, height: 150 } } }
		]);
	});

	it('reports how the window changed when it is resized, and by which edges', () => {
		const { handlers } = attach();

		resizeOptions().listeners.move({
			deltaRect: { left: -8, top: 0, width: 8, height: 5 },
			edges: { left: true, right: false, top: false, bottom: true },
			ctrlKey: false,
			metaKey: false
		});

		expect(handlers.onResize).toHaveBeenCalledExactlyOnceWith(
			{ x: -8, y: 0, width: 8, height: 5 },
			{ left: true, right: false, bottom: true },
			false
		);
	});

	it('reports edges that interact.js leaves out as not dragged', () => {
		const { handlers } = attach();

		resizeOptions().listeners.move({
			deltaRect: { left: 0, top: 0, width: 8, height: 0 },
			edges: { right: true },
			ctrlKey: false,
			metaKey: false
		});

		expect(handlers.onResize).toHaveBeenCalledExactlyOnceWith(
			{ x: 0, y: 0, width: 8, height: 0 },
			{ left: false, right: true, bottom: false },
			false
		);
	});

	it.each(['ctrlKey', 'metaKey'])('reports that %s is held while resizing', (key) => {
		const { handlers } = attach();

		resizeOptions().listeners.move({
			deltaRect: { left: 0, top: 0, width: 8, height: 0 },
			edges: { right: true },
			ctrlKey: false,
			metaKey: false,
			[key]: true
		});

		expect(handlers.onResize.mock.calls[0][2]).toBe(true);
	});

	it('reports the end of a resize', () => {
		const { handlers } = attach();

		resizeOptions().listeners.end();

		expect(handlers.onEnd).toHaveBeenCalledOnce();
	});

	it('stops listening when the window goes away', () => {
		const { cleanup } = attach();

		cleanup?.();

		expect(interactable.unset).toHaveBeenCalledOnce();
	});
});
