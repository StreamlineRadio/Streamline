import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import ModuleToasts from './ModuleToasts.svelte';
import type { WindowToast } from './window-toasts.svelte';

const toast = (
	id: number,
	text = `message ${id}`,
	kind: WindowToast['kind'] = 'error'
): WindowToast => ({
	id,
	kind,
	text,
	lasting: false,
	folded: false,
	repeats: 0
});

const lastingToast = (id: number, text = `problem ${id}`): WindowToast => ({
	...toast(id, text),
	lasting: true
});

/** The height of the window below its title bar, which jsdom does not lay out. */
let contentHeight = 192;
const resizeObservations: { callback: ResizeObserverCallback; target: Element }[] = [];

class ResizeObserverStub {
	#callback: ResizeObserverCallback;
	constructor(callback: ResizeObserverCallback) {
		this.#callback = callback;
	}
	observe(target: Element) {
		resizeObservations.push({ callback: this.#callback, target });
	}
	unobserve() {}
	disconnect() {}
}

const shownTexts = () => screen.queryAllByRole('alert').map((alert) => alert.textContent?.trim());
const dismiss = (text: string) =>
	within(screen.getByText(text).closest<HTMLElement>('[role="alert"]')!).getByRole('button', {
		name: 'Dismiss'
	});

describe('ModuleToasts', () => {
	beforeEach(() => {
		contentHeight = 192;
		resizeObservations.length = 0;
		vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(() => contentHeight);
		vi.stubGlobal('ResizeObserver', ResizeObserverStub);
	});

	afterEach(() => {
		vi.useRealTimers();
		vi.restoreAllMocks();
		vi.unstubAllGlobals();
	});

	it('shows the toast of the module in its own colours, in the compact form', () => {
		render(ModuleToasts, {
			toasts: [toast(1, "Couldn't load a.mp3")],
			onclose: vi.fn(),
			onfold: vi.fn(),
			onfit: vi.fn()
		});

		expect(screen.getByRole('alert')).toHaveTextContent("Couldn't load a.mp3");
		expect(screen.getByRole('alert')).toHaveClass('bg-danger-950', 'text-xs');
	});

	it('shows the text of a module as text, never as HTML', () => {
		render(ModuleToasts, {
			toasts: [toast(1, '<b>bold</b>')],
			onclose: vi.fn(),
			onfold: vi.fn(),
			onfit: vi.fn()
		});

		expect(screen.getByRole('alert')).toHaveTextContent('<b>bold</b>');
		expect(screen.getByRole('alert').querySelector('b')).toBeNull();
	});

	it('lies over the content, lets clicks beside the toasts through, and stays below menus and dialogs', () => {
		const { container } = render(ModuleToasts, {
			toasts: [toast(1)],
			onclose: vi.fn(),
			onfold: vi.fn(),
			onfit: vi.fn()
		});
		const layer = container.querySelector('[data-module-toasts]')!;

		expect(layer).toHaveClass('absolute', 'inset-0', 'pointer-events-none');
		expect(layer.querySelector('[role="presentation"]')).toHaveClass('pointer-events-auto');
		const zIndex = Number(/\bz-(\d+)/.exec(layer.className)?.[1]);
		// The menus of a module are z-40 and its dialogs z-50.
		expect(zIndex).toBeGreaterThan(10);
		expect(zIndex).toBeLessThan(40);
	});

	it('scrolls its toasts inside the window, so an opened one under another never runs past it', () => {
		const { container } = render(ModuleToasts, {
			toasts: [toast(1), toast(2), toast(3)],
			onclose: vi.fn(),
			onfold: vi.fn(),
			onfit: vi.fn()
		});
		const layer = container.querySelector('[data-module-toasts]')!;
		const stack = layer.querySelector('[role="presentation"]')!;

		// A flex column no taller than the window, so the stack in it shrinks and scrolls.
		expect(stack.parentElement!.parentElement).toBe(layer);
		expect(stack.parentElement).toHaveClass('flex', 'flex-col', 'max-h-full');
		expect(stack).toHaveClass('min-h-0', 'overflow-y-auto', 'overflow-x-hidden');
		// The count of waiting toasts goes under the stack, out of its scroll box.
		expect(screen.getByText('+2').parentElement!.parentElement).toBe(stack);
		expect(stack).not.toHaveClass('relative');
		expect(stack.parentElement).toHaveClass('relative');
	});

	it('closes a toast when its X is clicked', async () => {
		const onclose = vi.fn();
		render(ModuleToasts, { toasts: [toast(7)], onclose, onfold: vi.fn(), onfit: vi.fn() });

		await fireEvent.click(dismiss('message 7'));

		expect(onclose).toHaveBeenCalledExactlyOnceWith(7);
	});

	describe('the countdown', () => {
		beforeEach(() => {
			vi.useFakeTimers();
		});

		it.each<[WindowToast['kind'], number]>([
			['info', 8_000],
			['success', 8_000],
			['warning', 15_000],
			['error', 15_000]
		])('closes a %s toast after %i ms', (kind, countdownMs) => {
			const onclose = vi.fn();
			render(ModuleToasts, {
				toasts: [toast(3, 'Done', kind)],
				onclose,
				onfold: vi.fn(),
				onfit: vi.fn()
			});

			vi.advanceTimersByTime(countdownMs - 1);
			expect(onclose).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);

			expect(onclose).toHaveBeenCalledExactlyOnceWith(3);
		});

		it('starts the full countdown of a waiting toast once it shows', async () => {
			const onclose = vi.fn();
			const { rerender } = render(ModuleToasts, {
				toasts: [toast(1, 'older'), toast(2, 'newer')],
				onclose,
				onfold: vi.fn(),
				onfit: vi.fn()
			});
			vi.advanceTimersByTime(10_000);

			await rerender({ toasts: [toast(1, 'older')] });
			vi.advanceTimersByTime(14_999);
			expect(onclose).not.toHaveBeenCalledWith(1);
			vi.advanceTimersByTime(1);

			expect(onclose).toHaveBeenCalledWith(1);
		});
	});

	describe('a message that is said again while it is open', () => {
		beforeEach(() => {
			vi.useFakeTimers();
		});

		it('starts its countdown again from the full time, and stays in its place', async () => {
			contentHeight = 400;
			const onclose = vi.fn();
			const { rerender } = render(ModuleToasts, {
				toasts: [toast(1, 'Try again in a moment.'), toast(2, 'other')],
				onclose,
				onfold: vi.fn(),
				onfit: vi.fn()
			});
			vi.advanceTimersByTime(14_000);

			await rerender({
				toasts: [{ ...toast(1, 'Try again in a moment.'), repeats: 1 }, toast(2, 'other')]
			});
			vi.advanceTimersByTime(1_000);

			expect(onclose).toHaveBeenCalledExactlyOnceWith(2);
			vi.advanceTimersByTime(13_999);
			expect(onclose).not.toHaveBeenCalledWith(1);
			vi.advanceTimersByTime(1);
			expect(onclose).toHaveBeenCalledWith(1);
			expect(shownTexts()).toEqual(['other', 'Try again in a moment.']);
		});
	});

	describe('a toast that lasts', () => {
		const hide = (text: string) =>
			within(screen.getByText(text).closest<HTMLElement>('[role="alert"]')!).getByRole('button', {
				name: 'Hide'
			});

		it('has no countdown ring, and no countdown', () => {
			vi.useFakeTimers();
			const onclose = vi.fn();
			const onfold = vi.fn();
			const { container } = render(ModuleToasts, {
				toasts: [lastingToast(1)],
				onclose,
				onfold,
				onfit: vi.fn()
			});

			vi.advanceTimersByTime(24 * 60 * 60 * 1000);

			expect(container.querySelector('.toast-ring')).toBeNull();
			expect(onclose).not.toHaveBeenCalled();
			expect(onfold).not.toHaveBeenCalled();
			expect(shownTexts()).toEqual(['problem 1']);
		});

		it('has an X that says Hide, and folds the toast instead of closing it', async () => {
			const onclose = vi.fn();
			const onfold = vi.fn();
			render(ModuleToasts, { toasts: [lastingToast(4)], onclose, onfold, onfit: vi.fn() });

			await fireEvent.click(hide('problem 4'));

			expect(onfold).toHaveBeenCalledExactlyOnceWith(4);
			expect(onclose).not.toHaveBeenCalled();
			expect(screen.queryByRole('button', { name: 'Dismiss' })).toBeNull();
		});

		it('is red, like any other error', () => {
			render(ModuleToasts, {
				toasts: [lastingToast(1)],
				onclose: vi.fn(),
				onfold: vi.fn(),
				onfit: vi.fn()
			});

			expect(screen.getByRole('alert')).toHaveClass('bg-danger-950');
		});

		it('does not show while it is folded, and does not count as waiting', () => {
			contentHeight = 192;
			render(ModuleToasts, {
				toasts: [{ ...lastingToast(1), folded: true }, toast(2), toast(3)],
				onclose: vi.fn(),
				onfold: vi.fn(),
				onfit: vi.fn()
			});

			expect(shownTexts()).toEqual(['message 3']);
			expect(screen.getByText('+1')).toBeInTheDocument();
		});

		it('shows again when it is no longer folded, in the place it had', async () => {
			contentHeight = 600;
			const folded = { ...lastingToast(1), folded: true };
			const { rerender } = render(ModuleToasts, {
				toasts: [folded, toast(2)],
				onclose: vi.fn(),
				onfold: vi.fn(),
				onfit: vi.fn()
			});

			await rerender({ toasts: [{ ...folded, folded: false }, toast(2)] });

			expect(shownTexts()).toEqual(['message 2', 'problem 1']);
		});

		it('leaves a toast with a countdown on its X that closes it', async () => {
			const onclose = vi.fn();
			const onfold = vi.fn();
			render(ModuleToasts, { toasts: [toast(5)], onclose, onfold, onfit: vi.fn() });

			await fireEvent.click(dismiss('message 5'));

			expect(onclose).toHaveBeenCalledExactlyOnceWith(5);
			expect(onfold).not.toHaveBeenCalled();
		});
	});

	describe('while a dialog of the window is open', () => {
		beforeEach(() => {
			vi.useFakeTimers();
		});

		it('holds the countdown, so no message runs out unseen behind the dimmed window, and starts over once the dialog is gone', async () => {
			const onclose = vi.fn();
			const { rerender } = render(ModuleToasts, {
				toasts: [toast(1)],
				onclose,
				onfold: vi.fn(),
				onfit: vi.fn(),
				paused: true
			});

			vi.advanceTimersByTime(24 * 60 * 60 * 1000);
			expect(onclose).not.toHaveBeenCalled();
			await rerender({ paused: false });
			vi.advanceTimersByTime(14_999);
			expect(onclose).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);

			expect(onclose).toHaveBeenCalledExactlyOnceWith(1);
		});
	});

	describe('how many show', () => {
		const five = [1, 2, 3, 4, 5].map((id) => toast(id));

		it('shows one at 240x224, the newest, and how many more wait', () => {
			contentHeight = 192;
			render(ModuleToasts, { toasts: five, onclose: vi.fn(), onfold: vi.fn(), onfit: vi.fn() });

			expect(shownTexts()).toEqual(['message 5']);
			expect(screen.getByText('+4')).toBeInTheDocument();
		});

		it('shows one in the smallest window, where not even one fits in a third of it', () => {
			contentHeight = 118;
			render(ModuleToasts, { toasts: five, onclose: vi.fn(), onfold: vi.fn(), onfit: vi.fn() });

			expect(shownTexts()).toEqual(['message 5']);
		});

		it('shows as many as fit in the top third of a tall window', () => {
			contentHeight = 600;
			render(ModuleToasts, { toasts: five, onclose: vi.fn(), onfold: vi.fn(), onfit: vi.fn() });

			expect(shownTexts()).toEqual([
				'message 5',
				'message 4',
				'message 3',
				'message 2',
				'message 1'
			]);
		});

		it('closes up and brings the next one in as soon as the X closed one under the pointer', async () => {
			contentHeight = 250;
			const { rerender } = render(ModuleToasts, {
				toasts: five,
				onclose: vi.fn(),
				onfold: vi.fn(),
				onfit: vi.fn()
			});
			await fireEvent.pointerOver(screen.getAllByRole('alert')[0]);

			await fireEvent.click(dismiss('message 5'));
			await rerender({ toasts: five.slice(0, 4) });

			expect(shownTexts()).toEqual(['message 4', 'message 3']);
			expect(screen.getByText('+2')).toBeInTheDocument();
		});

		it('tells how many it draws at once, and again when the window gets another size', async () => {
			contentHeight = 600;
			const onfit = vi.fn();
			render(ModuleToasts, { toasts: five, onclose: vi.fn(), onfold: vi.fn(), onfit });
			expect(onfit).toHaveBeenLastCalledWith(5);

			contentHeight = 250;
			for (const { callback, target } of resizeObservations) {
				callback([{ target } as ResizeObserverEntry], {} as ResizeObserver);
			}
			await tick();

			expect(onfit).toHaveBeenLastCalledWith(2);
		});

		it('counts again when the window gets another size', async () => {
			contentHeight = 600;
			render(ModuleToasts, { toasts: five, onclose: vi.fn(), onfold: vi.fn(), onfit: vi.fn() });

			contentHeight = 250;
			for (const { callback, target } of resizeObservations) {
				callback([{ target } as ResizeObserverEntry], {} as ResizeObserver);
			}
			await tick();

			expect(shownTexts()).toEqual(['message 5', 'message 4']);
			expect(screen.getByText('+3')).toBeInTheDocument();
		});
	});

	describe('the keyboard focus', () => {
		/** A module window with a button of the module and the toast layer over it. */
		function renderInWindow(toasts: WindowToast[]) {
			const moduleWindow = document.createElement('section');
			moduleWindow.dataset.windowId = 'deck-a';
			moduleWindow.innerHTML = '<button>Play</button>';
			document.body.append(moduleWindow);
			const rendered = render(ModuleToasts, {
				target: moduleWindow,
				props: { toasts, onclose: vi.fn(), onfold: vi.fn(), onfit: vi.fn() }
			});
			return { ...rendered, play: screen.getByRole('button', { name: 'Play' }) };
		}

		afterEach(() => {
			document.body.innerHTML = '';
		});

		it('goes back to where it was in the window when the toast that has it closes', async () => {
			const { play, rerender } = renderInWindow([toast(1)]);
			play.focus();
			dismiss('message 1').focus();

			await rerender({ toasts: [] });

			expect(document.activeElement).toBe(play);
		});

		it('goes back there also while the pointer keeps the place of the closed toast', async () => {
			contentHeight = 600;
			const { play, rerender } = renderInWindow([toast(1), toast(2)]);
			await fireEvent.pointerOver(screen.getAllByRole('alert')[0]);
			play.focus();
			dismiss('message 2').focus();

			await rerender({ toasts: [toast(1)] });

			expect(document.activeElement).toBe(play);
		});

		it('stays where it is when another toast closes', async () => {
			contentHeight = 600;
			const { rerender } = renderInWindow([toast(1), toast(2)]);
			const stays = dismiss('message 2');
			stays.focus();

			await rerender({ toasts: [toast(2)] });

			expect(document.activeElement).toBe(stays);
		});

		it('does not go to another window', async () => {
			const otherWindow = document.createElement('button');
			otherWindow.textContent = 'Other window';
			document.body.append(otherWindow);
			const { rerender } = renderInWindow([toast(1)]);
			otherWindow.focus();
			dismiss('message 1').focus();

			await rerender({ toasts: [] });

			expect(document.activeElement).not.toBe(otherWindow);
		});
	});
});
