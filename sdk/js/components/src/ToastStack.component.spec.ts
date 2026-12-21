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

/** Draws each toast as its text, and notes which toasts were drawn, in the order they were. */
const drawn: string[] = [];
const toast = createRawSnippet((shown: () => Item) => ({
	render: () => `<p role="alert">${shown().text}</p>`,
	setup: () => {
		drawn.push(shown().text);
	}
}));

const renderStack = (toasts: Item[], max?: number) => {
	drawn.length = 0;
	return render(ToastStack<Item>, { toasts, max, toast });
};

const shownTexts = () => screen.queryAllByRole('alert').map((alert) => alert.textContent?.trim());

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
