import { beforeEach, describe, expect, it, vi, type Mock } from 'vitest';
import { DRAG_THRESHOLD, dragRows, type RowDragHandlers } from './reorder-drag';

const { interactable, interact } = vi.hoisted(() => {
	const interactable = { styleCursor: vi.fn(), draggable: vi.fn(), unset: vi.fn() };
	interactable.styleCursor.mockReturnValue(interactable);
	interactable.draggable.mockReturnValue(interactable);
	return { interactable, interact: vi.fn(() => interactable) };
});

vi.mock('interactjs', () => ({ default: interact }));

const NO_KEYS = { shiftKey: false, ctrlKey: false, altKey: false };
const NOTHING_HELD = { shift: false, add: false };

type Mocks = { [Name in keyof RowDragHandlers]-?: Mock<NonNullable<RowDragHandlers[Name]>> };

function attach(overrides: Partial<Mocks> = {}, allowFrom?: string) {
	const handlers: Mocks = {
		begin: vi.fn(() => true),
		move: vi.fn(),
		drop: vi.fn(),
		cancel: vi.fn(),
		escaped: vi.fn(),
		...overrides
	};
	const element = document.createElement('div');
	const cleanup = dragRows(handlers, allowFrom)(element);
	const listeners = interactable.draggable.mock.calls.at(-1)![0].listeners;
	const interaction = { stop: vi.fn() };
	return {
		element,
		handlers,
		cleanup,
		interaction,
		start: (x: number, y: number) => listeners.start({ clientX0: x, clientY0: y, interaction }),
		move: (x: number, y: number, keys: Partial<typeof NO_KEYS> = {}) =>
			listeners.move({ client: { x, y }, interaction, ...NO_KEYS, ...keys }),
		end: (x: number, y: number, keys: Partial<typeof NO_KEYS> = {}) =>
			listeners.end({ client: { x, y }, interaction, ...NO_KEYS, ...keys })
	};
}

describe('dragRows', () => {
	beforeEach(() => {
		interact.mockClear();
		interactable.styleCursor.mockClear();
		interactable.draggable.mockClear();
		interactable.unset.mockClear();
	});

	it('lets the user drag the element by its song rows, and leaves the cursor to the list', () => {
		const { element } = attach();

		expect(interact).toHaveBeenCalledWith(element);
		expect(interactable.styleCursor).toHaveBeenCalledWith(false);
		expect(interactable.draggable.mock.calls[0][0].allowFrom).toBe('[data-song-row]');
	});

	it('waits until the pointer is a few pixels from where it went down, so a click is no drag', () => {
		const { handlers, start, move } = attach();

		start(100, 100);
		move(100 + DRAG_THRESHOLD - 1, 100);
		expect(handlers.begin).not.toHaveBeenCalled();
		expect(handlers.move).not.toHaveBeenCalled();
		move(100, 100 + DRAG_THRESHOLD);

		expect(handlers.begin).toHaveBeenCalledExactlyOnceWith(
			{ x: 100, y: 100 },
			{ shift: false, additive: false }
		);
		expect(handlers.move).toHaveBeenCalledExactlyOnceWith(
			{ x: 100, y: 100 + DRAG_THRESHOLD },
			NOTHING_HELD
		);
	});

	it.each([
		['nothing', {}, { shift: false, additive: false }],
		['Shift', { shiftKey: true }, { shift: true, additive: false }],
		['Ctrl', { ctrlKey: true }, { shift: false, additive: true }],
		['Cmd', { metaKey: true }, { shift: false, additive: true }]
	])(
		'says that %s was held when the pointer went down, not what is held since',
		(_name, held, press) => {
			const { element, handlers, start, move } = attach();
			element.dispatchEvent(new PointerEvent('pointerdown', held));
			start(10, 10);

			move(10, 40, { ctrlKey: true, shiftKey: true });

			expect(handlers.begin).toHaveBeenCalledExactlyOnceWith({ x: 10, y: 10 }, press);
		}
	);

	it('follows the pointer from then on, and tells where it is let go', () => {
		const { handlers, start, move, end } = attach();
		start(10, 10);

		move(10, 40);
		move(12, 70);
		end(15, 80);

		expect(handlers.begin).toHaveBeenCalledOnce();
		expect(handlers.move.mock.calls).toEqual([
			[{ x: 10, y: 40 }, NOTHING_HELD],
			[{ x: 12, y: 70 }, NOTHING_HELD]
		]);
		expect(handlers.drop).toHaveBeenCalledExactlyOnceWith({ x: 15, y: 80 }, NOTHING_HELD);
	});

	it('tells that the songs are to be added when Ctrl, or Option on a Mac, is held as the pointer is let go', () => {
		for (const keys of [{ ctrlKey: true }, { altKey: true }]) {
			const { handlers, start, move, end } = attach();
			start(10, 10);
			move(10, 40);

			end(15, 80, keys);

			expect(handlers.drop).toHaveBeenCalledExactlyOnceWith(
				{ x: 15, y: 80 },
				{ shift: false, add: true }
			);
		}
	});

	it('tells whether Shift is held, also on the way', () => {
		const { handlers, start, move, end } = attach();
		start(10, 10);

		move(10, 40, { shiftKey: true });
		end(15, 80, { shiftKey: true });

		const held = { shift: true, add: false };
		expect(handlers.move).toHaveBeenCalledExactlyOnceWith({ x: 10, y: 40 }, held);
		expect(handlers.drop).toHaveBeenCalledExactlyOnceWith({ x: 15, y: 80 }, held);
	});

	it('cancels the drag when the pointer is lost, and drops nothing', () => {
		const { handlers, interaction, start, move, end } = attach();
		start(10, 10);
		move(10, 50);

		window.dispatchEvent(new Event('pointercancel'));
		end(10, 50);

		expect(interaction.stop).toHaveBeenCalledOnce();
		expect(handlers.cancel).toHaveBeenCalledOnce();
		expect(handlers.drop).not.toHaveBeenCalled();
	});

	it('drags by other rows when it is told which', () => {
		attach({}, '[data-folder-row]');

		expect(interactable.draggable.mock.calls[0][0].allowFrom).toBe('[data-folder-row]');
	});

	it('drops nothing when the pointer never went far enough, which is a click', () => {
		const { handlers, start, move, end } = attach();
		start(10, 10);

		move(11, 11);
		end(11, 11);

		expect(handlers.drop).not.toHaveBeenCalled();
		expect(handlers.cancel).not.toHaveBeenCalled();
	});

	it('stops the drag when the row can not be dragged, and drops nothing', () => {
		const { handlers, interaction, start, move, end } = attach({ begin: vi.fn(() => false) });
		start(10, 10);

		move(10, 50);
		move(10, 80);
		end(10, 80);

		expect(interaction.stop).toHaveBeenCalledOnce();
		expect(handlers.move).not.toHaveBeenCalled();
		expect(handlers.drop).not.toHaveBeenCalled();
	});

	it('cancels the drag on Escape, and drops nothing when the pointer is let go', () => {
		const { handlers, interaction, start, move, end } = attach();
		start(10, 10);
		move(10, 50);

		window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
		end(10, 90);

		expect(interaction.stop).toHaveBeenCalledOnce();
		expect(handlers.cancel).toHaveBeenCalledOnce();
		expect(handlers.escaped).toHaveBeenCalledOnce();
		expect(handlers.drop).not.toHaveBeenCalled();
	});

	it('ignores Escape when nothing is dragged, and after a drag is over', () => {
		const { handlers, start, move, end } = attach();

		window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
		start(10, 10);
		move(10, 50);
		end(10, 50);
		window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));

		expect(handlers.cancel).not.toHaveBeenCalled();
	});

	it('begins again with the next drag', () => {
		const { handlers, start, move, end } = attach();
		start(10, 10);
		move(10, 50);
		end(10, 50);

		start(20, 20);
		move(20, 60);

		expect(handlers.begin).toHaveBeenCalledTimes(2);
		expect(handlers.begin).toHaveBeenLastCalledWith({ x: 20, y: 20 }, expect.anything());
	});

	it('cancels the drag when the element goes, and stops listening', () => {
		const { cleanup, handlers, start, move } = attach();
		start(10, 10);
		move(10, 50);

		cleanup?.();
		window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));

		expect(interactable.unset).toHaveBeenCalledOnce();
		expect(handlers.cancel).toHaveBeenCalledOnce();
	});
});
