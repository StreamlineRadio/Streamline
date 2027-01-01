import { afterEach, beforeEach, describe, it, expect, vi } from 'vitest';
import { render, fireEvent, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import Toast from './Toast.svelte';

describe('Toast', () => {
	it('renders the message', () => {
		const { getByText } = render(Toast, {
			message: 'Something went wrong',
			type: 'error',
			onClose: vi.fn()
		});
		expect(getByText('Something went wrong')).toBeTruthy();
	});

	it('calls onClose when close button clicked', async () => {
		const onClose = vi.fn();
		const { getByRole } = render(Toast, { message: 'Test', type: 'info', onClose });
		await fireEvent.click(getByRole('button'));
		expect(onClose).toHaveBeenCalledOnce();
	});

	it('keeps room for the other texts it can change to, without saying them', () => {
		const { container, getByRole } = render(Toast, {
			message: 'Short.',
			roomFor: ['A much longer text.'],
			type: 'error',
			onClose: vi.fn()
		});

		expect(getByRole('alert').textContent.trim()).toBe('Short.');
		const room = container.querySelector('[data-room="A much longer text."]')!;
		expect(room).toHaveClass('invisible');
		expect(room).toHaveAttribute('aria-hidden', 'true');
	});

	it('scrolls a message that is taller than the window, beside its X (class check only)', () => {
		const { getByText, getByRole } = render(Toast, {
			message: 'Very long',
			type: 'error',
			onClose: vi.fn()
		});

		const scrolls = getByText('Very long');
		expect(scrolls).toHaveClass('max-h-[calc(100dvh-7rem)]', 'overflow-y-auto');
		expect(scrolls).not.toContainElement(getByRole('button'));
	});

	describe('a message by keyboard', () => {
		let textHeight = 100;
		/** Calls back on every observe, as a ResizeObserver does once it starts. */
		class ResizeObserverStub {
			#callback: () => void;
			constructor(callback: () => void) {
				this.#callback = callback;
			}
			observe() {
				this.#callback();
			}
			disconnect() {}
		}

		// jsdom has no layout: the box shows 100 pixels of a text that is as high as the test says.
		beforeEach(() => {
			vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(100);
			vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockImplementation(() => textHeight);
			vi.stubGlobal('ResizeObserver', ResizeObserverStub);
		});

		afterEach(() => {
			vi.restoreAllMocks();
			vi.unstubAllGlobals();
		});

		const renderWith = async (height: number, roomFor: string[] = []) => {
			textHeight = height;
			const toast = render(Toast, { message: 'Long', type: 'error', onClose: vi.fn(), roomFor });
			await tick();
			return toast;
		};

		it('has a tab stop while it scrolls, with a focus ring and its text as its name', async () => {
			await renderWith(300);

			const box = screen.getByRole('group', { name: 'Long' });
			expect(box).toHaveAttribute('tabindex', '0');
			expect(box).toHaveClass('overflow-y-auto', 'focus-visible:ring-2');
		});

		it('has no tab stop while it fits', async () => {
			await renderWith(100);

			expect(screen.queryByRole('group')).toBeNull();
			expect(screen.getByText('Long')).not.toHaveAttribute('tabindex');
		});

		it('looks again when the text changes, as the box may keep its size', async () => {
			const { rerender } = await renderWith(100);

			textHeight = 300;
			await rerender({ message: 'Longer' });
			await tick();
			expect(screen.getByRole('group', { name: 'Longer' })).toHaveAttribute('tabindex', '0');

			textHeight = 100;
			await rerender({ message: 'Short' });
			await tick();
			expect(screen.queryByRole('group')).toBeNull();
		});

		it('is named after the text it shows, and does not scroll to a longer one', async () => {
			await renderWith(300, ['Another, longer text.']);

			const box = screen.getByRole('group', { name: 'Long' });
			expect(box).toHaveAttribute('tabindex', '0');
			expect(box.querySelector('[data-room]')).toHaveClass(
				'max-h-[calc(100dvh-7rem)]',
				'overflow-hidden'
			);
		});
	});

	it('applies danger surface for error type', () => {
		const { container } = render(Toast, { message: 'Err', type: 'error', onClose: vi.fn() });
		expect(container.querySelector('.bg-danger-950')).toBeTruthy();
	});

	it('applies warning surface for warning type', () => {
		const { container } = render(Toast, { message: 'Warn', type: 'warning', onClose: vi.fn() });
		expect(container.querySelector('.bg-warning-950')).toBeTruthy();
	});

	it('applies info surface for info type', () => {
		const { container } = render(Toast, { message: 'Info', type: 'info', onClose: vi.fn() });
		expect(container.querySelector('.bg-info-950')).toBeTruthy();
	});

	it('applies success surface for success type', () => {
		const { container } = render(Toast, { message: 'Done', type: 'success', onClose: vi.fn() });
		expect(container.querySelector('.bg-success-950')).toBeTruthy();
	});

	it.each(['error', 'warning'] as const)('lets the message of a %s toast be selected', (type) => {
		const { getByText } = render(Toast, { message: 'Went wrong', type, onClose: vi.fn() });

		expect(getByText('Went wrong')).toHaveClass('select-text');
	});

	it.each(['info', 'success'] as const)('keeps the message of a %s toast unselectable', (type) => {
		const { getByText } = render(Toast, { message: 'All fine', type, onClose: vi.fn() });

		expect(getByText('All fine')).not.toHaveClass('select-text');
	});

	it('has the wrap-anywhere class on the message column (class check only, jsdom has no layout)', () => {
		const fileName = 'Evening_Show_Opening_Jingle_Final_Master_2026-12-15_v22.flac';
		const { getByText } = render(Toast, {
			message: `Cannot open ${fileName}`,
			type: 'error',
			onClose: vi.fn()
		});

		expect(getByText(`Cannot open ${fileName}`).parentElement).toHaveClass('wrap-anywhere');
	});

	describe('the countdown', () => {
		beforeEach(() => {
			vi.useFakeTimers();
		});

		afterEach(() => {
			vi.useRealTimers();
		});

		it('closes the toast when the countdown ends', () => {
			const onClose = vi.fn();
			render(Toast, { message: 'Test', type: 'info', onClose, durationMs: 5000 });

			vi.advanceTimersByTime(4999);
			expect(onClose).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);
			expect(onClose).toHaveBeenCalledOnce();
		});

		it('holds the countdown while the pointer is over the toast', async () => {
			const onClose = vi.fn();
			const { getByRole } = render(Toast, {
				message: 'Test',
				type: 'warning',
				onClose,
				durationMs: 15_000
			});

			vi.advanceTimersByTime(14_000);
			await fireEvent.mouseEnter(getByRole('alert'));
			vi.advanceTimersByTime(24 * 60 * 60 * 1000);

			expect(onClose).not.toHaveBeenCalled();
		});

		it('starts the countdown over from the full time when the pointer leaves', async () => {
			const onClose = vi.fn();
			const { getByRole } = render(Toast, {
				message: 'Test',
				type: 'warning',
				onClose,
				durationMs: 15_000
			});
			await fireEvent.mouseEnter(getByRole('alert'));
			vi.advanceTimersByTime(60_000);

			await fireEvent.mouseLeave(getByRole('alert'));
			vi.advanceTimersByTime(14_999);
			expect(onClose).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);

			expect(onClose).toHaveBeenCalledOnce();
		});

		it('holds the countdown ring full while the pointer is over the toast, and runs it again when the pointer leaves', async () => {
			const { container, getByRole } = render(Toast, {
				message: 'Test',
				type: 'warning',
				onClose: vi.fn(),
				durationMs: 15_000
			});
			const ring = () => container.querySelector('.toast-ring')!;
			expect(ring()).toHaveStyle({ animationPlayState: 'running' });

			vi.advanceTimersByTime(10_000);
			await fireEvent.mouseEnter(getByRole('alert'));
			expect(ring()).toHaveStyle({ animationPlayState: 'paused' });

			await fireEvent.mouseLeave(getByRole('alert'));
			expect(ring()).toHaveStyle({ animationPlayState: 'running' });
		});

		it('holds the countdown while the keyboard focus is inside the toast', () => {
			const onClose = vi.fn();
			const { getByRole } = render(Toast, {
				message: 'Test',
				type: 'warning',
				onClose,
				durationMs: 15_000
			});

			vi.advanceTimersByTime(14_000);
			getByRole('button').focus();
			vi.advanceTimersByTime(24 * 60 * 60 * 1000);

			expect(onClose).not.toHaveBeenCalled();
		});

		it('starts the countdown over from the full time when the keyboard focus leaves', () => {
			const onClose = vi.fn();
			const { getByRole } = render(Toast, {
				message: 'Test',
				type: 'warning',
				onClose,
				durationMs: 15_000
			});
			getByRole('button').focus();
			vi.advanceTimersByTime(60_000);

			getByRole('button').blur();
			vi.advanceTimersByTime(14_999);
			expect(onClose).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);

			expect(onClose).toHaveBeenCalledOnce();
		});

		it('keeps holding the countdown when the keyboard focus moves between the buttons of the toast', () => {
			const onClose = vi.fn();
			const { getAllByRole } = render(Toast, {
				message: 'Test',
				type: 'warning',
				onClose,
				durationMs: 15_000,
				actionLabel: 'Open',
				onAction: vi.fn()
			});
			const [actionButton, closeButton] = getAllByRole('button');

			actionButton.focus();
			closeButton.focus();
			vi.advanceTimersByTime(24 * 60 * 60 * 1000);

			expect(onClose).not.toHaveBeenCalled();
		});

		it('holds the countdown while either the pointer is over the toast or the keyboard focus is inside it', async () => {
			const onClose = vi.fn();
			const { getByRole } = render(Toast, {
				message: 'Test',
				type: 'warning',
				onClose,
				durationMs: 15_000
			});
			await fireEvent.mouseEnter(getByRole('alert'));
			getByRole('button').focus();

			await fireEvent.mouseLeave(getByRole('alert'));
			vi.advanceTimersByTime(24 * 60 * 60 * 1000);
			expect(onClose).not.toHaveBeenCalled();

			getByRole('button').blur();
			vi.advanceTimersByTime(15_000);
			expect(onClose).toHaveBeenCalledOnce();
		});

		it('keeps in place what takes a press on the close button when the focus enters, so the first click is not lost', async () => {
			const { getByRole } = render(Toast, {
				message: 'Test',
				type: 'warning',
				onClose: vi.fn(),
				durationMs: 15_000
			});
			const closeButton = getByRole('button');
			const takesPress = [closeButton, ...closeButton.querySelectorAll('*')].filter(
				(element) => !element.closest('.pointer-events-none')
			);

			closeButton.focus();
			await tick();

			for (const element of takesPress) {
				expect(element).toBeInTheDocument();
			}
		});

		it('holds the countdown while its owner asks for it, and starts over from the full time when it lets go', async () => {
			const onClose = vi.fn();
			const { rerender } = render(Toast, {
				message: 'Test',
				type: 'warning',
				onClose,
				durationMs: 15_000,
				hold: true
			});

			vi.advanceTimersByTime(24 * 60 * 60 * 1000);
			expect(onClose).not.toHaveBeenCalled();
			await rerender({ hold: false });
			vi.advanceTimersByTime(14_999);
			expect(onClose).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);

			expect(onClose).toHaveBeenCalledOnce();
		});

		it('holds the countdown from the moment its owner asks for it', async () => {
			const onClose = vi.fn();
			const { rerender } = render(Toast, {
				message: 'Test',
				type: 'warning',
				onClose,
				durationMs: 15_000
			});

			vi.advanceTimersByTime(14_000);
			await rerender({ hold: true });
			vi.advanceTimersByTime(24 * 60 * 60 * 1000);

			expect(onClose).not.toHaveBeenCalled();
		});

		it('starts the countdown over from the full time when its owner says the same thing again', async () => {
			const onClose = vi.fn();
			const { rerender } = render(Toast, {
				message: 'Test',
				type: 'warning',
				onClose,
				durationMs: 15_000
			});
			vi.advanceTimersByTime(14_000);

			await rerender({ renewed: 1 });
			vi.advanceTimersByTime(14_999);
			expect(onClose).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);

			expect(onClose).toHaveBeenCalledOnce();
		});

		it('stays open without a countdown, even when the keyboard focus enters', () => {
			const onClose = vi.fn();
			const { getByRole } = render(Toast, {
				message: 'Test',
				type: 'info',
				onClose,
				durationMs: null
			});

			getByRole('button').focus();
			vi.advanceTimersByTime(24 * 60 * 60 * 1000);

			expect(onClose).not.toHaveBeenCalled();
		});

		describe('while the window is not visible', () => {
			const showWindow = (visibilityState: DocumentVisibilityState) => {
				vi.spyOn(document, 'visibilityState', 'get').mockReturnValue(visibilityState);
				document.dispatchEvent(new Event('visibilitychange'));
			};

			afterEach(() => {
				vi.restoreAllMocks();
			});

			it('stops counting down when the window is hidden, and counts from the full time when it is shown again', () => {
				const onClose = vi.fn();
				render(Toast, { message: 'Test', type: 'info', onClose, durationMs: 5000 });

				vi.advanceTimersByTime(4000);
				showWindow('hidden');
				vi.advanceTimersByTime(24 * 60 * 60 * 1000);
				expect(onClose).not.toHaveBeenCalled();

				showWindow('visible');
				vi.advanceTimersByTime(4999);
				expect(onClose).not.toHaveBeenCalled();
				vi.advanceTimersByTime(1);
				expect(onClose).toHaveBeenCalledOnce();
			});

			it('does not start counting down when it opens in a hidden window', () => {
				vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden');
				const onClose = vi.fn();
				render(Toast, { message: 'Test', type: 'error', onClose, durationMs: 5000 });

				vi.advanceTimersByTime(24 * 60 * 60 * 1000);
				expect(onClose).not.toHaveBeenCalled();

				showWindow('visible');
				vi.advanceTimersByTime(5000);
				expect(onClose).toHaveBeenCalledOnce();
			});
		});

		it('stays open without a countdown, even when the pointer enters', async () => {
			const onClose = vi.fn();
			const { getByRole } = render(Toast, {
				message: 'Test',
				type: 'info',
				onClose,
				durationMs: null
			});

			await fireEvent.mouseEnter(getByRole('alert'));
			vi.advanceTimersByTime(24 * 60 * 60 * 1000);

			expect(onClose).not.toHaveBeenCalled();
		});

		it('shows the countdown ring only with a countdown', () => {
			const withCountdown = render(Toast, {
				message: 'Test',
				type: 'info',
				onClose: vi.fn(),
				durationMs: 5000
			});
			expect(withCountdown.container.querySelector('.toast-ring')).toBeTruthy();
			withCountdown.unmount();

			const withoutCountdown = render(Toast, {
				message: 'Test',
				type: 'info',
				onClose: vi.fn(),
				durationMs: null
			});
			expect(withoutCountdown.container.querySelector('.toast-ring')).toBeNull();
		});
	});

	describe('the label of the close button', () => {
		it('says Dismiss unless the owner gives it another word', () => {
			render(Toast, { message: 'Test', type: 'info', onClose: vi.fn() });

			expect(screen.getByRole('button', { name: 'Dismiss' })).toBeInTheDocument();
		});

		it('says what the owner gives it', () => {
			render(Toast, { message: 'Test', type: 'error', onClose: vi.fn(), closeLabel: 'Hide' });

			expect(screen.getByRole('button', { name: 'Hide' })).toBeInTheDocument();
			expect(screen.queryByRole('button', { name: 'Dismiss' })).toBeNull();
		});
	});

	describe('the space around the text', () => {
		// jsdom has no layout: the e2e test of the app measures the letters. These check that the
		// buttons, which are taller than a line of text, take the difference off their margin.
		it.each([
			['a toast', false, '-mb-1'],
			['a compact toast', true, '-mb-[3.5px]']
		])('leaves the height of %s to its text, not to its close button', (_name, compact, margin) => {
			render(Toast, { message: 'One line', type: 'info', onClose: vi.fn(), compact });

			expect(screen.getByRole('button', { name: 'Dismiss' })).toHaveClass(margin);
		});

		it('gives a message with a button the same padding as one without, and only takes height off the close button', () => {
			render(Toast, {
				message: 'One line',
				type: 'info',
				onClose: vi.fn(),
				actionLabel: 'Undo',
				onAction: vi.fn()
			});

			expect(screen.getByRole('alert')).toHaveClass('pt-2.5', 'pb-3.5');
			expect(screen.getByRole('button', { name: 'Dismiss' })).toHaveClass('-mb-1');
			expect(screen.getByRole('button', { name: 'Undo' })).not.toHaveClass('-mb-1');
		});
	});

	describe('the compact form', () => {
		const longText =
			"Couldn't load Evening_Show_Opening_Jingle_Final_Master_2026-12-15_v22.flac: the file is not a song the app can read.";
		const message = () => screen.getByText(longText);
		const arrow = () => screen.queryByRole('button', { name: 'Show the whole message' });
		const stripe = () => screen.getByRole('alert').querySelector('.bg-danger-500');

		/** jsdom has no layout: the message is as tall as the lines it has, and shows `shownLines`. */
		function layOut(lines: number, shownLines: number) {
			vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockReturnValue(lines * 15);
			vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(
				Math.min(lines, shownLines) * 15
			);
		}

		/** Calls back on every observe, as a ResizeObserver does once it starts. */
		const resizeCallbacks: (() => void)[] = [];
		class ResizeObserverStub {
			#callback: () => void;
			constructor(callback: () => void) {
				this.#callback = callback;
			}
			observe() {
				resizeCallbacks.push(this.#callback);
				this.#callback();
			}
			unobserve() {}
			disconnect() {}
		}
		const resize = async (lines: number) => {
			layOut(lines, 2);
			resizeCallbacks.forEach((callback) => callback());
			await tick();
		};

		const renderCompact = (text = longText) =>
			render(Toast, { message: text, type: 'error', onClose: vi.fn(), compact: true });

		beforeEach(() => {
			resizeCallbacks.length = 0;
			vi.stubGlobal('ResizeObserver', ResizeObserverStub);
		});

		afterEach(() => {
			vi.restoreAllMocks();
			vi.unstubAllGlobals();
		});

		it('shows at most 2 lines of small text', () => {
			layOut(1, 2);
			renderCompact();

			expect(message()).toHaveClass('line-clamp-2');
			expect(screen.getByRole('alert')).toHaveClass('text-xs');
			expect(screen.getByRole('alert')).not.toHaveClass('text-sm');
		});

		it('lets its error be selected, also when the whole message is open', async () => {
			layOut(4, 2);
			renderCompact();
			await tick();
			expect(message()).toHaveClass('select-text');

			await fireEvent.click(arrow()!);
			expect(message()).toHaveClass('select-text');
		});

		it('keeps an info message unselectable', () => {
			layOut(1, 2);
			render(Toast, { message: longText, type: 'info', onClose: vi.fn(), compact: true });

			expect(message()).not.toHaveClass('select-text');
		});

		it('has a border at the bottom only, without the stripe on the left', () => {
			layOut(1, 2);
			renderCompact();

			expect(screen.getByRole('alert')).toHaveClass('border-b');
			expect(screen.getByRole('alert')).not.toHaveClass('border');
			expect(stripe()).toBeNull();
		});

		it('has no arrow while the whole message fits in its 2 lines', () => {
			layOut(2, 2);
			renderCompact();

			expect(arrow()).toBeNull();
		});

		it('has an arrow when the 2 lines cut the message off', async () => {
			layOut(4, 2);
			renderCompact();
			await tick();

			expect(arrow()).toBeInTheDocument();
			expect(arrow()).toHaveAttribute('aria-expanded', 'false');
		});

		it('has its buttons at the bottom in a stack that grows upward, where they keep their place', async () => {
			layOut(4, 2);
			render(Toast, {
				message: longText,
				type: 'info',
				onClose: vi.fn(),
				compact: true,
				growsUpward: true
			});
			await tick();

			expect(arrow()).toHaveClass('self-end');
			expect(screen.getByRole('button', { name: 'Dismiss' })).toHaveClass('self-end');
		});

		it('looks again when the toast gets wider or narrower', async () => {
			layOut(2, 2);
			renderCompact();

			await resize(3);
			expect(arrow()).toBeInTheDocument();

			await resize(2);
			expect(arrow()).toBeNull();
		});

		it('opens the whole message with the arrow, and closes it again, and tells a screen reader', async () => {
			layOut(4, 2);
			renderCompact();
			await tick();

			await fireEvent.click(arrow()!);
			expect(message()).not.toHaveClass('line-clamp-2');
			expect(message()).toHaveClass('overflow-y-auto');
			expect(arrow()).toHaveAttribute('aria-expanded', 'true');
			expect(arrow()).toHaveAttribute('aria-controls', message().id);
			expect(arrow()!.firstElementChild).toHaveClass('rotate-180');

			await fireEvent.click(arrow()!);
			expect(message()).toHaveClass('line-clamp-2');
			expect(arrow()).toHaveAttribute('aria-expanded', 'false');
			expect(arrow()!.firstElementChild).not.toHaveClass('rotate-180');
		});

		it('keeps the arrow while the message is open, which then has room for all of it', async () => {
			layOut(4, 2);
			renderCompact();
			await tick();
			await fireEvent.click(arrow()!);

			layOut(4, 4);
			resizeCallbacks.forEach((callback) => callback());
			await tick();

			expect(arrow()).toBeInTheDocument();
		});

		it('takes the keyboard focus on the arrow, a button that Enter and Space press', async () => {
			layOut(4, 2);
			renderCompact();
			await tick();

			arrow()!.focus();

			expect(document.activeElement).toBe(arrow());
			expect(arrow()).toHaveAttribute('type', 'button');
		});

		it('keeps the normal form as it was: no line limit and no arrow', async () => {
			layOut(4, 2);
			render(Toast, { message: longText, type: 'error', onClose: vi.fn() });
			await tick();

			expect(message()).not.toHaveClass('line-clamp-2');
			expect(arrow()).toBeNull();
			expect(screen.getByRole('alert')).toHaveClass('text-sm', 'rounded-lg', 'border', 'pl-4');
			expect(stripe()).toHaveClass('w-1');
		});
	});

	describe('the action', () => {
		it('has no action button unless it gets an action label', () => {
			const { getAllByRole } = render(Toast, { message: 'Test', type: 'info', onClose: vi.fn() });

			expect(getAllByRole('button')).toHaveLength(1);
		});

		it('calls onAction when the action button is clicked, and leaves closing to the caller', async () => {
			const onAction = vi.fn();
			const onClose = vi.fn();
			const { getByRole } = render(Toast, {
				message: 'Test',
				type: 'warning',
				onClose,
				actionLabel: 'Restart',
				onAction
			});

			await fireEvent.click(getByRole('button', { name: 'Restart' }));

			expect(onAction).toHaveBeenCalledOnce();
			expect(onClose).not.toHaveBeenCalled();
		});
	});
});
