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
/** What each drawn toast gets now, as the text it was drawn with stays. */
const given = new Map<number, () => Item>();
const toast = createRawSnippet((shown: () => Item) => ({
	render: () =>
		`<p role="alert">${shown().text}<button data-toast-dismiss aria-label="Dismiss ${shown().text}"><svg></svg></button></p>`,
	setup: () => {
		drawn.push(shown().text);
		given.set(shown().id, shown);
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

		it('gives a toast that changes in its place what it says now', async () => {
			const { container, rerender } = renderStack([first, second]);
			await fireEvent.pointerOver(container.firstElementChild!);

			await rerender({ toasts: [item(1, 'changed'), second] });

			expect(given.get(1)!().text).toBe('changed');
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

		it('keeps the place of a toast that closes by itself after it was closed with its X and came back', async () => {
			const { container, rerender } = await renderHeld([first, second, third]);
			await pressX('second');
			await rerender({ toasts: [first, third] });
			await fireEvent.pointerLeave(container.firstElementChild!);
			await rerender({ toasts: [first, second, third] });
			await fireEvent.pointerOver(container.firstElementChild!);
			expect(shownTexts()).toEqual(['third', 'second', 'first']);

			await rerender({ toasts: [first, third] });

			expect(shownTexts()).toEqual(['third', 'second', 'first']);
			expect(screen.getByText('second').parentElement).toHaveClass('invisible');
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

	describe('while its owner holds it', () => {
		const gapOf = (text: string) => screen.getByText(text).parentElement!;

		it('keeps every toast in its place, also when one closes and another opens', async () => {
			const { rerender } = renderStack([first, second]);
			await rerender({ hold: true });

			await rerender({ toasts: [second, third] });

			expect(shownTexts()).toEqual(['second', 'first']);
			expect(gapOf('first')).toHaveClass('invisible');
			expect(gapOf('first')).toHaveProperty('inert', true);
			expect(gapOf('second')).not.toHaveClass('invisible');
			expect(screen.getByText('+1')).toBeInTheDocument();
		});

		it('leaves a gap for a toast closed with its X too', async () => {
			const { container, rerender } = renderStack([first, second, third], 2);
			await rerender({ hold: true });
			await fireEvent.pointerOver(container.firstElementChild!);

			await pressX('third');
			await rerender({ toasts: [first, second] });

			expect(shownTexts()).toEqual(['third', 'second']);
			expect(gapOf('third')).toHaveClass('invisible');
		});

		it('keeps the gaps once every toast has closed', async () => {
			const { rerender } = renderStack([first, second]);
			await rerender({ hold: true });

			await rerender({ toasts: [] });

			expect(shownTexts()).toEqual(['second', 'first']);
		});

		it('closes up when its owner lets go', async () => {
			const { rerender } = renderStack([first, second]);
			await rerender({ hold: true });
			await rerender({ toasts: [second, third] });

			await rerender({ hold: false });

			expect(shownTexts()).toEqual(['third', 'second']);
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

	it('keeps two closing toasts where they were while the lower one still slides', async () => {
		const { rerender } = renderStack([first, second]);
		const lower = elementOf('first')!;
		// Each toast is painted 30 px below the ones before it that are still in the flow.
		vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (
			this: Element
		) {
			const siblings = [...(this.parentElement?.children ?? [])] as HTMLElement[];
			const above = siblings.slice(0, siblings.indexOf(this as HTMLElement));
			const inFlow = above.filter((sibling) => sibling.style.position !== 'absolute');
			const out = (this as HTMLElement).style.position === 'absolute';
			return new DOMRect(0, out ? 0 : 30 * inFlow.length, 300, 29);
		});
		// Svelte leaves a toast that still runs an animation in the flow.
		vi.spyOn(Element.prototype, 'getAnimations').mockImplementation(function (this: Element) {
			return this === lower ? [{} as Animation] : [];
		});

		await rerender({ toasts: [] });
		await tick();

		expect(lower.style.translate).toBe('0px 30px');
	});

	it('keeps its height until a closed toast has left, so none slides past its end', async () => {
		vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(120);
		const { container, rerender } = renderStack([first, second]);
		const stack = container.firstElementChild as HTMLElement;

		await rerender({ toasts: [second] });
		await tick();

		expect(stack.style.minHeight).toBe('120px');
		await finishAnimations();
		expect(stack.style.minHeight).toBe('');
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
		// jsdom has no layout, so it knows no offset parent.
		beforeEach(() => {
			vi.spyOn(HTMLElement.prototype, 'offsetParent', 'get').mockImplementation(function (
				this: HTMLElement
			) {
				return this.parentElement;
			});
		});

		/** Shows `open` under one more toast, which is then closed and still on its way out. */
		const renderClosing = async (...open: Item[]) => {
			const rendered = renderStack([...open, third]);
			await rendered.rerender({ toasts: open });
			await tick();
			return rendered;
		};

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
			const { container } = await renderClosing(first);
			const pressed = slide('first', 30);

			await pressAt(container.firstElementChild!, 5);

			expect(pressed).toHaveBeenCalledOnce();
		});

		it('goes there also when the page sends no click, as WebKit may during a slide', async () => {
			const { container } = await renderClosing(first);
			const pressed = slide('first', 30);

			await pressAt(container.firstElementChild!, 5, { click: false });

			expect(pressed).toHaveBeenCalledOnce();
		});

		it('goes there also from a button of another toast painted over it', async () => {
			await renderClosing(first, second);
			const resting = slide('second', 30);
			const painted = screen.getByRole('button', { name: 'Dismiss first' });
			const pressedPainted = vi.fn();
			painted.addEventListener('click', pressedPainted);

			await pressAt(painted, 5);

			expect(resting).toHaveBeenCalledOnce();
			expect(pressedPainted).not.toHaveBeenCalled();
		});

		it('leaves a press that is on no resting button alone', async () => {
			const { container } = await renderClosing(first);
			const pressed = slide('first', 30);

			await pressAt(container.firstElementChild!, 45);

			expect(pressed).not.toHaveBeenCalled();
		});

		it('goes there too when the close is over before the pointer is let go', async () => {
			const { container } = await renderClosing(first);
			const pressed = slide('first', 30);
			const stack = container.firstElementChild!;
			const at = { button: 0, clientX: 10, clientY: 5 };

			await fireEvent.pointerDown(stack, at);
			await finishAnimations();
			await fireEvent.pointerUp(stack, at);

			expect(pressed).toHaveBeenCalledOnce();
		});

		it('leaves a press alone while the toasts slide for a new one', async () => {
			const { container, rerender } = renderStack([first]);
			await rerender({ toasts: [first, second] });
			const pressed = slide('first', 30);

			await pressAt(container.firstElementChild!, 5);

			expect(pressed).not.toHaveBeenCalled();
		});

		it.each(['pointerUp', 'pointerCancel'] as const)(
			'forgets the press after a %s outside the stack',
			async (ending) => {
				const { container } = await renderClosing(first);
				const pressed = slide('first', 30);
				const stack = container.firstElementChild!;
				const at = { button: 0, clientX: 10, clientY: 5 };

				await fireEvent.pointerDown(stack, at);
				await fireEvent[ending](document.body, { button: 0, clientX: 500, clientY: 500 });
				// A drag that began elsewhere ends on the message.
				await fireEvent.pointerUp(stack, at);

				expect(pressed).not.toHaveBeenCalled();
			}
		);

		it('does nothing when the pointer is let go off the button', async () => {
			const { container } = await renderClosing(first);
			const pressed = slide('first', 30);
			const stack = container.firstElementChild!;

			await fireEvent.pointerDown(stack, { button: 0, clientX: 10, clientY: 5 });
			await fireEvent.pointerUp(stack, { button: 0, clientX: 10, clientY: 45 });

			expect(pressed).not.toHaveBeenCalled();
		});
	});
});
