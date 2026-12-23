import { fireEvent, render, screen } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import { describe, expect, it } from 'vitest';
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
