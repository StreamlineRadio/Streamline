import { afterEach, beforeEach, describe, it, expect, vi } from 'vitest';
import { render, fireEvent } from '@testing-library/svelte';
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
