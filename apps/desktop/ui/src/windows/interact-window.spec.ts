import { beforeEach, describe, expect, it, vi, type Mock } from 'vitest';
import { interactDialog, interactWindow } from './interact-window';

const { interactable, interact } = vi.hoisted(() => {
	const interactable = {
		draggable: vi.fn(),
		resizable: vi.fn(),
		on: vi.fn(),
		unset: vi.fn()
	};
	interactable.draggable.mockReturnValue(interactable);
	interactable.resizable.mockReturnValue(interactable);
	interactable.on.mockReturnValue(interactable);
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

function gestures(): { resizable: boolean; onMove: Mock; onResize: Mock; onEnd: Mock } {
	return { resizable: true, onMove: vi.fn(), onResize: vi.fn(), onEnd: vi.fn() };
}

interface Place {
	x: number;
	y: number;
	width: number;
	height: number;
}

function placeAt(element: HTMLElement, { x, y, width, height }: Place) {
	element.getBoundingClientRect = () =>
		({ x, y, width, height, left: x, top: y, right: x + width, bottom: y + height }) as DOMRect;
}

function attach(handlers = gestures()) {
	const workspace = document.createElement('div');
	const element = document.createElement('div');
	workspace.append(element);
	placeAt(workspace, { x: 0, y: 40, width: 1000, height: 600 });
	placeAt(element, { x: 100, y: 90, width: 300, height: 200 });
	const cleanup = interactWindow(handlers)(element);
	return { element, workspace, handlers, cleanup };
}

/** What interact.js asks for while the window is dragged or resized. */
function reach(options: { restriction?: unknown; outer?: unknown }) {
	const area = options.restriction ?? options.outer;
	if (typeof area !== 'function') throw new Error('the reach is not asked for when it is needed');
	return area();
}

function dragOptions() {
	return interactable.draggable.mock.calls[0][0];
}

function resizeOptions() {
	return interactable.resizable.mock.calls[0][0];
}

/** Whether the browser may start to select text now. */
const maySelect = () => window.dispatchEvent(new Event('selectstart', { cancelable: true }));

/** The user presses, and interact.js knows whether that takes hold of what it is on. */
function press(action: 'drag' | 'resize' | null) {
	window.dispatchEvent(new PointerEvent('pointerdown'));
	const [type, listener] = interactable.on.mock.calls.at(-1)!;
	expect(type).toBe('down');
	listener({ interaction: { prepared: { name: action } } });
}

const letGo = () => window.dispatchEvent(new PointerEvent('pointerup'));

describe('interactWindow', () => {
	beforeEach(() => {
		letGo();
		interactable.on.mockClear();
		interact.mockClear();
		interactable.draggable.mockClear();
		interactable.resizable.mockClear();
		interactable.unset.mockClear();
	});

	it('only moves a window that is not to be resized', () => {
		attach({ ...gestures(), resizable: false });

		expect(interactable.draggable).toHaveBeenCalledOnce();
		expect(resizeOptions().enabled).toBe(false);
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

	it('restricts a dragged window to what it can reach', () => {
		attach();

		expect(dragOptions().modifiers).toEqual([
			{ modifier: 'restrictRect', options: { restriction: expect.any(Function) } }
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

	it('marks the window from the start of a drag to its end', () => {
		const { element } = attach();

		dragOptions().listeners.start();
		expect(element).toHaveAttribute('data-dragging');

		dragOptions().listeners.end();
		expect(element).not.toHaveAttribute('data-dragging');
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

	/** The part of the window that keeps a press from being a resize. */
	function ignoredPart(content: string) {
		attach();
		const pressedIn = document.createElement('div');
		pressedIn.innerHTML = content;
		return pressedIn.querySelector('p')!.closest(resizeOptions().ignoreFrom);
	}

	it.each([
		['while the window is dimmed, under its dialog', '<div data-dimmed><p></p></div>'],
		['from a menu, which can stick out of the window', '<ul role="menu"><li><p></p></li></ul>']
	])('does not resize %s', (_when, content) => {
		expect(ignoredPart(content)).not.toBeNull();
	});

	it('resizes from any other part of the window', () => {
		expect(ignoredPart('<div><p></p></div>')).toBeNull();
	});

	it('restricts a resized window to what it can reach, and to a minimum size', () => {
		attach();

		expect(resizeOptions().modifiers).toEqual([
			{ modifier: 'restrictEdges', options: { outer: expect.any(Function) } },
			{ modifier: 'restrictSize', options: { min: { width: 200, height: 150 } } }
		]);
	});

	describe('what a window can reach', () => {
		const wholeParent = { left: 0, top: 40, right: 1000, bottom: 640 };

		it.each([
			['dragged', () => dragOptions().modifiers[0].options],
			['resized', () => resizeOptions().modifiers[0].options]
		])('is the whole parent for a window that is inside it, when it is %s', (_gesture, options) => {
			attach();

			expect(reach(options())).toEqual(wholeParent);
		});

		it('includes the place of a window that sticks out of its parent, so it does not jump when taken hold of', () => {
			const { element } = attach();
			placeAt(element, { x: 900, y: 500, width: 300, height: 200 });

			expect(reach(dragOptions().modifiers[0].options)).toEqual({
				left: 0,
				top: 40,
				right: 1200,
				bottom: 700
			});
		});

		it('includes a window that sticks out to the left and the top', () => {
			const { element } = attach();
			placeAt(element, { x: -50, y: 10, width: 300, height: 200 });

			expect(reach(resizeOptions().modifiers[0].options)).toEqual({
				left: -50,
				top: 10,
				right: 1000,
				bottom: 640
			});
		});

		it('stays what it was when the gesture began, also when the window moves', () => {
			const { element } = attach();
			placeAt(element, { x: 900, y: 500, width: 300, height: 200 });
			reach(dragOptions().modifiers[0].options);

			placeAt(element, { x: 100, y: 90, width: 300, height: 200 });

			expect(reach(dragOptions().modifiers[0].options)).toMatchObject({ right: 1200, bottom: 700 });
		});

		it.each([
			['a drag', () => dragOptions().listeners.end()],
			['a resize', () => resizeOptions().listeners.end()]
		])('is taken again when %s has ended', (_gesture, end) => {
			const { element } = attach();
			placeAt(element, { x: 900, y: 500, width: 300, height: 200 });
			reach(dragOptions().modifiers[0].options);
			end();

			placeAt(element, { x: 100, y: 90, width: 300, height: 200 });

			expect(reach(dragOptions().modifiers[0].options)).toEqual(wholeParent);
		});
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

	it.each(['drag', 'resize'] as const)(
		'selects no text while the user holds the window for a %s, and can after that',
		(action) => {
			attach();

			press(action);
			expect(maySelect()).toBe(false);

			letGo();
			expect(maySelect()).toBe(true);
		}
	);

	it('leaves the text alone in a press that takes hold of nothing', () => {
		attach();

		press(null);

		expect(maySelect()).toBe(true);
	});

	it.each(['pointercancel', 'pointerdown'])(
		'selects text again after a %s, when the app never heard that the user let go',
		(type) => {
			attach();
			press('resize');

			window.dispatchEvent(new PointerEvent(type));

			expect(maySelect()).toBe(true);
		}
	);

	describe('with text that is selected', () => {
		const selection = getSelection()!;

		beforeEach(() => {
			document.body.innerHTML = '<p>Yesterday</p>';
			selection.selectAllChildren(document.body.firstElementChild!);
		});

		/** What WebKit does when the press takes the focus out of the window with the text. */
		function loseSelection() {
			selection.removeAllRanges();
			document.dispatchEvent(new Event('selectionchange'));
		}

		it.each(['drag', 'resize'] as const)(
			'keeps it when the user holds a window for a %s',
			(action) => {
				attach();

				press(action);
				loseSelection();

				expect(String(selection)).toBe('Yesterday');
			}
		);

		it('leaves it to the browser in a press that takes hold of nothing, and after the gesture', () => {
			attach();
			press(null);
			loseSelection();
			expect(String(selection)).toBe('');

			selection.selectAllChildren(document.body.firstElementChild!);
			press('resize');
			letGo();
			loseSelection();
			expect(String(selection)).toBe('');
		});
	});

	it('stops listening when the window goes away', () => {
		const { cleanup } = attach();

		cleanup?.();

		expect(interactable.unset).toHaveBeenCalledOnce();
	});
});

describe('interactDialog', () => {
	const onMove = vi.fn();

	function attachDialog() {
		const slot = document.createElement('div');
		return { slot, cleanup: interactDialog(onMove)(slot) };
	}

	beforeEach(() => {
		onMove.mockClear();
		interact.mockClear();
		interactable.draggable.mockClear();
		interactable.resizable.mockClear();
		interactable.unset.mockClear();
	});

	it('drags by the header of the dialog, and not by the button in it', () => {
		const { slot } = attachDialog();

		expect(interact).toHaveBeenCalledWith(slot);
		expect(dragOptions()).toMatchObject({ allowFrom: '[data-drag-handle]', ignoreFrom: 'button' });
	});

	it('has no edges to resize by', () => {
		attachDialog();

		expect(interactable.resizable).not.toHaveBeenCalled();
	});

	it('keeps the dialog inside the workspace', () => {
		attachDialog();

		expect(dragOptions().modifiers).toEqual([
			{ modifier: 'restrictRect', options: { restriction: 'parent' } }
		]);
	});

	it('reports how far the dialog was dragged', () => {
		attachDialog();

		dragOptions().listeners.move({ dx: 12, dy: -4 });

		expect(onMove).toHaveBeenCalledExactlyOnceWith(12, -4);
	});

	it('stops listening when the dialog goes away', () => {
		const { cleanup } = attachDialog();

		cleanup?.();

		expect(interactable.unset).toHaveBeenCalledOnce();
	});
});
