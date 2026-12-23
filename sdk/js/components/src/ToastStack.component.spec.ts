import { fireEvent, render, screen } from '@testing-library/svelte';
import { createRawSnippet, tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import ToastStack from './ToastStack.svelte';

interface Item {
	id: number;
	text: string;
}

const item = (id: number, text: string): Item => ({ id, text });
const first = item(1, 'first');
const second = item(2, 'second');
const third = item(3, 'third');
const fourth = item(4, 'fourth');

/** Draws each toast as its text and an X, and notes which toasts were drawn, in the order they were. */
const drawn: string[] = [];
const toast = createRawSnippet((shown: () => Item) => ({
	render: () =>
		`<p role="alert">${shown().text}<button data-toast-dismiss aria-label="Dismiss ${shown().text}"><svg></svg></button></p>`,
	setup: () => {
		drawn.push(shown().text);
	}
}));

const renderStack = (toasts: Item[], max?: number) => {
	drawn.length = 0;
	return render(ToastStack<Item>, { toasts, max, toast });
};

const shownTexts = () => screen.queryAllByRole('alert').map((alert) => alert.textContent?.trim());
/** A press on the X of the toast that says `text`, on the icon in it as a mouse would land. */
const pressX = (text: string) =>
	fireEvent.click(screen.getByRole('button', { name: `Dismiss ${text}` }).firstElementChild!);

describe('ToastStack', () => {
	it('puts the newest toast on top and the older ones below it', () => {
		renderStack([first, second, third]);

		expect(shownTexts()).toEqual(['third', 'second', 'first']);
	});

	it('puts a toast that opens later on top of the ones already open', async () => {
		const { rerender } = renderStack([first]);

		await rerender({ toasts: [first, second] });

		expect(shownTexts()).toEqual(['second', 'first']);
	});

	it('takes the class for its place and look', () => {
		const { container } = render(ToastStack<Item>, {
			toasts: [first],
			toast,
			class: 'fixed top-4 right-4'
		});

		expect(container.firstElementChild).toHaveClass('fixed', 'top-4', 'right-4');
	});

	describe('while the pointer is over the stack', () => {
		it('keeps the place of a toast that closes, and hides it', async () => {
			const { container, rerender } = renderStack([first, second]);
			await fireEvent.pointerOver(container.firstElementChild!);

			await rerender({ toasts: [first] });

			expect(shownTexts()).toEqual(['second', 'first']);
			const gone = screen.getByText('second').parentElement!;
			expect(gone).toHaveClass('invisible');
			expect(gone).toHaveProperty('inert', true);
			const stays = screen.getByText('first').parentElement!;
			expect(stays).not.toHaveClass('invisible');
			expect(stays).toHaveProperty('inert', false);
		});

		it('closes the stack up when the pointer leaves', async () => {
			const { container, rerender } = renderStack([first, second]);
			await fireEvent.pointerOver(container.firstElementChild!);
			await rerender({ toasts: [first] });

			await fireEvent.pointerLeave(container.firstElementChild!);

			expect(shownTexts()).toEqual(['first']);
		});

		it('shows a toast that opens at once once every held toast has closed', async () => {
			const { rerender } = renderStack([first]);
			await fireEvent.pointerOver(screen.getByRole('alert'));
			await rerender({ toasts: [] });

			await rerender({ toasts: [second] });

			expect(shownTexts()).toEqual(['second']);
		});

		it('holds the next toast under the pointer once the stack has been released', async () => {
			const { rerender } = renderStack([first]);
			await fireEvent.pointerOver(screen.getByRole('alert'));
			await rerender({ toasts: [] });
			await rerender({ toasts: [second] });
			await fireEvent.pointerOver(screen.getByRole('alert'));

			await rerender({ toasts: [second, third] });

			expect(shownTexts()).toEqual(['second']);
		});

		it('drops a closed toast below the last open one, as nothing moves', async () => {
			const { container, rerender } = renderStack([first, second, third]);
			await fireEvent.pointerOver(container.firstElementChild!);

			await rerender({ toasts: [second, third] });

			expect(shownTexts()).toEqual(['third', 'second']);
		});

		it('holds a toast that opens until the pointer leaves', async () => {
			const { container, rerender } = renderStack([first, second]);
			await fireEvent.pointerOver(container.firstElementChild!);

			await rerender({ toasts: [first, second, third] });
			expect(shownTexts()).toEqual(['second', 'first']);

			await fireEvent.pointerLeave(container.firstElementChild!);
			expect(shownTexts()).toEqual(['third', 'second', 'first']);
		});
	});

	describe('a toast closed with its X while the pointer is over the stack', () => {
		const waitingCount = () => screen.queryByText(/^\+\d+$/);

		const renderHeld = async (toasts: Item[], max?: number) => {
			const rendered = renderStack(toasts, max);
			await fireEvent.pointerOver(rendered.container.firstElementChild!);
			return rendered;
		};

		it('leaves no gap, so the ones below move up at once', async () => {
			const { rerender } = await renderHeld([first, second, third]);

			await pressX('third');
			await rerender({ toasts: [first, second] });

			expect(shownTexts()).toEqual(['second', 'first']);
		});

		it('keeps showing until it has closed, as the close may take a moment', async () => {
			await renderHeld([first, second]);

			await pressX('second');

			expect(shownTexts()).toEqual(['second', 'first']);
		});

		it('brings the next one waiting in at the end, and counts it off', async () => {
			const { rerender } = await renderHeld([first, second, third], 2);

			await pressX('third');
			await rerender({ toasts: [first, second] });

			expect(shownTexts()).toEqual(['second', 'first']);
			expect(waitingCount()).toBeNull();
		});

		it('brings the next one in where only one shows', async () => {
			const { rerender } = await renderHeld([first, second, third], 1);

			await pressX('third');
			await rerender({ toasts: [first, second] });

			expect(shownTexts()).toEqual(['second']);
			expect(waitingCount()).toHaveTextContent('+1');

			await pressX('second');
			await rerender({ toasts: [first] });

			expect(shownTexts()).toEqual(['first']);
			expect(waitingCount()).toBeNull();
		});

		it('brings a toast that opened under the pointer in at the end too', async () => {
			const { rerender } = await renderHeld([first, second]);
			await rerender({ toasts: [first, second, third] });
			expect(shownTexts()).toEqual(['second', 'first']);

			await pressX('second');
			await rerender({ toasts: [first, third] });

			expect(shownTexts()).toEqual(['first', 'third']);
		});

		it('still holds a toast that opens after the press', async () => {
			const { rerender } = await renderHeld([first, second]);
			await pressX('second');
			await rerender({ toasts: [first] });

			await rerender({ toasts: [first, third] });

			expect(shownTexts()).toEqual(['first']);
			expect(waitingCount()).toHaveTextContent('+1');
		});

		it('closes the gaps of the ones that closed by themselves too', async () => {
			const { rerender } = await renderHeld([first, second, third]);
			await rerender({ toasts: [first, second] });

			await pressX('second');
			await rerender({ toasts: [first] });

			expect(shownTexts()).toEqual(['first']);
		});

		it('does not bring back the row of the last one, which closed by itself', async () => {
			const { rerender } = await renderHeld([first, second, third], 2);
			await rerender({ toasts: [first, third] });
			expect(shownTexts()).toEqual(['third']);

			await pressX('third');
			await rerender({ toasts: [first] });

			expect(shownTexts()).toEqual(['first']);
		});

		it('leaves no gap between the one that moved up and the one that came in', async () => {
			const { rerender } = await renderHeld([first, second, third, fourth], 3);
			await rerender({ toasts: [first, third, fourth] });

			await pressX('fourth');
			await rerender({ toasts: [first, third] });

			expect(shownTexts()).toEqual(['third', 'first']);
		});

		it('ends the hold once the pointer moves outside it, as no pointerleave may come', async () => {
			const { rerender } = await renderHeld([first, second]);
			await pressX('first');
			await rerender({ toasts: [second] });

			await fireEvent.pointerMove(document.body);
			await rerender({ toasts: [second, third] });

			expect(shownTexts()).toEqual(['third', 'second']);
		});

		it('ends the hold when the pointer leaves the page without a move in it', async () => {
			const { rerender } = await renderHeld([first, second]);
			await pressX('first');
			await rerender({ toasts: [second] });

			await fireEvent.pointerLeave(document.body);
			await rerender({ toasts: [second, third] });

			expect(shownTexts()).toEqual(['third', 'second']);
		});

		it('keeps the hold while the pointer moves over it', async () => {
			const { rerender } = await renderHeld([first]);

			await fireEvent.pointerMove(screen.getByRole('alert'));
			await rerender({ toasts: [first, second] });

			expect(shownTexts()).toEqual(['first']);
		});

		it('keeps the place of one that came in once that closes by itself', async () => {
			const { rerender } = await renderHeld([first, second, third], 2);
			await pressX('third');
			await rerender({ toasts: [first, second] });

			await rerender({ toasts: [first] });

			expect(shownTexts()).toEqual(['second', 'first']);
			expect(screen.getByText('second').parentElement).toHaveClass('invisible');
		});
	});

	describe('with room for fewer toasts than are open', () => {
		const waitingCount = () => screen.queryByText(/^\+\d+$/);

		it('shows the newest ones, and how many more wait', () => {
			renderStack([first, second, third], 1);

			expect(shownTexts()).toEqual(['third']);
			expect(waitingCount()).toHaveTextContent('+2');
			expect(screen.getByText('2 more messages')).toHaveClass('sr-only');
		});

		it('says nothing about waiting toasts while all of them show', () => {
			renderStack([first, second], 2);

			expect(shownTexts()).toEqual(['second', 'first']);
			expect(waitingCount()).toBeNull();
		});

		it('draws a waiting toast only once there is room for it, so its countdown starts then', async () => {
			const { rerender } = renderStack([first, second], 1);
			expect(drawn).toEqual(['second']);

			await rerender({ toasts: [first] });

			expect(shownTexts()).toEqual(['first']);
			expect(drawn).toEqual(['second', 'first']);
			expect(waitingCount()).toBeNull();
		});

		it('sends a shown toast back to wait when a newer one takes its place', async () => {
			const { rerender } = renderStack([first], 1);

			await rerender({ toasts: [first, second] });

			expect(shownTexts()).toEqual(['second']);
			expect(waitingCount()).toHaveTextContent('+1');
		});

		it('shows more of them when there is more room', async () => {
			const { rerender } = renderStack([first, second, third], 1);

			await rerender({ max: 2 });

			expect(shownTexts()).toEqual(['third', 'second']);
			expect(waitingCount()).toHaveTextContent('+1');
		});

		it('counts a toast that opens while the pointer holds the stack as waiting', async () => {
			const { container, rerender } = renderStack([first], 1);
			await fireEvent.pointerOver(container.firstElementChild!);

			await rerender({ toasts: [first, second] });

			expect(shownTexts()).toEqual(['first']);
			expect(waitingCount()).toHaveTextContent('+1');
		});

		it('says 1 more message for one', () => {
			renderStack([first, second], 1);

			expect(screen.getByText('1 more message')).toBeInTheDocument();
		});
	});
});

describe('ToastStack, closing with a slide', () => {
	/** The animations Svelte started, which end only when a test says so. */
	let animations: { onfinish: null | (() => void) }[];

	const finishAnimations = async () => {
		do {
			await tick();
			for (const animation of animations.splice(0)) animation.onfinish?.();
		} while (animations.length > 0);
		await tick();
	};

	const elementOf = (text: string) => screen.queryByText(text)?.parentElement;

	beforeEach(() => {
		animations = [];
		vi.spyOn(Element.prototype, 'animate').mockImplementation(() => {
			const animation = { onfinish: null, cancel() {}, currentTime: 0, playState: 'running' };
			animations.push(animation);
			return animation as unknown as Animation;
		});
	});

	afterEach(() => {
		vi.restoreAllMocks();
		vi.unstubAllGlobals();
	});

	it('keeps a closed toast until it has left, inert and out of the flow', async () => {
		const { rerender } = renderStack([first, second]);

		await rerender({ toasts: [second] });
		await tick();

		expect(elementOf('first')).toHaveProperty('inert', true);
		expect(elementOf('first')).toHaveStyle({ position: 'absolute' });
		await finishAnimations();
		expect(shownTexts()).toEqual(['second']);
	});

	it('takes a toast out of the flow that closes while it is still sliding', async () => {
		const { rerender } = renderStack([first, second]);
		vi.spyOn(Element.prototype, 'getAnimations').mockReturnValue([{} as Animation]);

		await rerender({ toasts: [second] });
		await tick();

		expect(elementOf('first')).toHaveStyle({ position: 'absolute' });
	});

	it('takes a toast that only goes to wait away at once, as it is not closed', async () => {
		const { rerender } = renderStack([first], 1);

		await rerender({ toasts: [first, second] });
		await tick();

		expect(shownTexts()).toEqual(['second']);
	});

	it('takes a closed toast away at once for reduced motion', async () => {
		vi.stubGlobal('matchMedia', (query: string) => ({
			matches: query === '(prefers-reduced-motion: reduce)'
		}));
		const { rerender } = renderStack([first, second]);

		await rerender({ toasts: [second] });
		await tick();

		expect(shownTexts()).toEqual(['second']);
	});

	describe('a press while a toast is still painted away from where it rests', () => {
		/** Paints the toast that says `text` `down` px below its place, where its X rests at y 0 to
		 * 20 from the top of the stack. */
		const slide = (text: string, down: number) => {
			const toastElement = elementOf(text)!;
			const button = screen.getByRole('button', { name: `Dismiss ${text}` });
			vi.spyOn(toastElement, 'getBoundingClientRect').mockReturnValue(
				new DOMRect(0, down, 300, 20)
			);
			vi.spyOn(button, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, down, 20, 20));
			const pressed = vi.fn();
			button.addEventListener('click', pressed);
			return pressed;
		};

		/** A press and release at x 10, `y`, and the click the page may send after it. */
		const pressAt = async (target: Element, y: number, { click = true } = {}) => {
			const at = { button: 0, clientX: 10, clientY: y };
			await fireEvent.pointerDown(target, at);
			await fireEvent.pointerUp(target, at);
			if (click) await fireEvent.click(target, { ...at, detail: 1 });
		};

		it('goes to the toast that rests under the pointer', async () => {
			const { container } = renderStack([first]);
			const pressed = slide('first', 30);

			await pressAt(container.firstElementChild!, 5);

			expect(pressed).toHaveBeenCalledOnce();
		});

		it('goes there also when the page sends no click, as WebKit may during a slide', async () => {
			const { container } = renderStack([first]);
			const pressed = slide('first', 30);

			await pressAt(container.firstElementChild!, 5, { click: false });

			expect(pressed).toHaveBeenCalledOnce();
		});

		it('goes there also from a button of another toast painted over it', async () => {
			renderStack([first, second]);
			const resting = slide('second', 30);
			const painted = screen.getByRole('button', { name: 'Dismiss first' });
			const pressedPainted = vi.fn();
			painted.addEventListener('click', pressedPainted);

			await pressAt(painted, 5);

			expect(resting).toHaveBeenCalledOnce();
			expect(pressedPainted).not.toHaveBeenCalled();
		});

		it('leaves a press that is on no resting button alone', async () => {
			const { container } = renderStack([first]);
			const pressed = slide('first', 30);

			await pressAt(container.firstElementChild!, 45);

			expect(pressed).not.toHaveBeenCalled();
		});

		it('does nothing when the pointer is let go off the button', async () => {
			const { container } = renderStack([first]);
			const pressed = slide('first', 30);
			const stack = container.firstElementChild!;

			await fireEvent.pointerDown(stack, { button: 0, clientX: 10, clientY: 5 });
			await fireEvent.pointerUp(stack, { button: 0, clientX: 10, clientY: 45 });

			expect(pressed).not.toHaveBeenCalled();
		});
	});
});
