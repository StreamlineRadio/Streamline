import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { overwriteGetLocale } from '../paraglide/runtime.js';
import type { OpenToast, ToastKind } from './bindings';
import ToastHost from './ToastHost.svelte';

const { toastClose } = vi.hoisted(() => ({ toastClose: vi.fn() }));

vi.mock('./bindings', () => ({ commands: { toastClose } }));

const toast = (overrides: Partial<OpenToast> = {}): OpenToast => ({
	id: 1,
	kind: 'error',
	messageKey: 'deck_load_failed_missing',
	params: { file: 'jingle.mp3' },
	countdownMs: null,
	actionKey: null,
	...overrides
});

describe('ToastHost', () => {
	beforeEach(() => {
		toastClose.mockReset();
		toastClose.mockResolvedValue(undefined);
	});

	afterEach(() => {
		vi.useRealTimers();
	});

	it('shows nothing while no toast is open', () => {
		render(ToastHost, { toasts: [] });

		expect(screen.queryByRole('alert')).not.toBeInTheDocument();
	});

	it('shows the message in the language of the user, with the values the host sent', () => {
		render(ToastHost, { toasts: [toast()] });

		expect(screen.getByRole('alert')).toHaveTextContent(
			"Couldn't load jingle.mp3: the file is missing."
		);
	});

	it('shows a key that has no message as itself', () => {
		render(ToastHost, { toasts: [toast({ messageKey: 'no_such_message', params: {} })] });

		expect(screen.getByRole('alert')).toHaveTextContent('no_such_message');
	});

	it('sets the light text colour on the host, as it sits outside the root that sets it', () => {
		const { container } = render(ToastHost, { toasts: [toast()] });

		expect(container.firstElementChild).toHaveClass('text-primary-100');
	});

	it('is pinned to the top right, below the header, and at most 24rem wide', () => {
		const { container } = render(ToastHost, { toasts: [toast()] });

		expect(container.firstElementChild).toHaveClass('fixed', 'top-[4.5rem]', 'right-4', 'max-w-sm');
		expect(container.firstElementChild).not.toHaveClass('bottom-12', 'max-w-md');
	});

	it.each<[ToastKind, string]>([
		['success', 'bg-success-950'],
		['info', 'bg-info-950'],
		['warning', 'bg-warning-950'],
		['error', 'bg-danger-950']
	])('shows a %s toast in its own colours', (kind, surfaceClass) => {
		render(ToastHost, { toasts: [toast({ kind })] });

		expect(screen.getByRole('alert')).toHaveClass(surfaceClass);
	});

	it('puts the newest toast on top and the older ones below it', () => {
		render(ToastHost, {
			toasts: [
				toast({ id: 1, messageKey: 'first', params: {} }),
				toast({ id: 2, messageKey: 'second', params: {} }),
				toast({ id: 3, messageKey: 'third', params: {} })
			]
		});

		expect(screen.getAllByRole('alert').map((alert) => alert.textContent?.trim())).toEqual([
			'third',
			'second',
			'first'
		]);
	});

	it('puts a toast that opens later on top of the ones already open', async () => {
		const first = toast({ id: 1, messageKey: 'first', params: {} });
		const { rerender } = render(ToastHost, { toasts: [first] });

		await rerender({ toasts: [first, toast({ id: 2, messageKey: 'second', params: {} })] });

		expect(screen.getAllByRole('alert').map((alert) => alert.textContent?.trim())).toEqual([
			'second',
			'first'
		]);
	});

	it('keeps the place of a toast that closes while the pointer is over the stack', async () => {
		const first = toast({ id: 1, messageKey: 'first', params: {} });
		const second = toast({ id: 2, messageKey: 'second', params: {} });
		const { container, rerender } = render(ToastHost, { toasts: [first, second] });
		await fireEvent.pointerOver(container.firstElementChild!);

		await rerender({ toasts: [first] });

		expect(screen.getAllByRole('alert').map((alert) => alert.textContent?.trim())).toEqual([
			'second',
			'first'
		]);
		expect(screen.getByText('second').closest('[role=alert]')!.parentElement).toHaveClass(
			'invisible'
		);
	});

	it('leaves no gap for a toast closed with its X while the pointer is over the stack', async () => {
		const first = toast({ id: 1, messageKey: 'first', params: {} });
		const second = toast({ id: 2, messageKey: 'second', params: {} });
		const { rerender } = render(ToastHost, { toasts: [first, second] });
		const [newest] = screen.getAllByRole('alert');
		await fireEvent.pointerOver(newest);

		await fireEvent.click(within(newest).getByRole('button', { name: 'Dismiss' }));
		await rerender({ toasts: [first] });

		expect(screen.getAllByRole('alert').map((alert) => alert.textContent?.trim())).toEqual([
			'first'
		]);
	});

	it('leaves no gap for a toast closed with its action button under the pointer either', async () => {
		const first = toast({ id: 1, messageKey: 'first', params: {} });
		const second = toast({
			id: 2,
			messageKey: 'second',
			params: {},
			actionKey: 'quit_on_air_quit'
		});
		const { rerender } = render(ToastHost, { toasts: [first, second] });
		const [newest] = screen.getAllByRole('alert');
		await fireEvent.pointerOver(newest);

		await fireEvent.click(within(newest).getByRole('button', { name: 'Quit' }));
		await rerender({ toasts: [first] });

		expect(screen.getAllByRole('alert').map((alert) => alert.textContent?.trim())).toEqual([
			'first'
		]);
	});

	describe('the message of an encoder with a problem', () => {
		afterEach(() => overwriteGetLocale(() => 'en'));

		it.each([
			[
				'en',
				'encoder_keeps_failing',
				"The encoder \u2068Main\u2069 isn't live because of a problem. It keeps trying. The Encoders window says why."
			],
			[
				'nl',
				'encoder_keeps_failing',
				'De encoder \u2068Main\u2069 is niet live door een probleem. Hij blijft het proberen. In het venster Encoders staat waarom.'
			],
			[
				'en',
				'encoder_stopped',
				'The encoder \u2068Main\u2069 stopped because of a problem. The Encoders window says why.'
			],
			[
				'nl',
				'encoder_stopped',
				'De encoder \u2068Main\u2069 is gestopt door een probleem. In het venster Encoders staat waarom.'
			]
		] as const)('names it (%s, %s)', (locale, messageKey, text) => {
			overwriteGetLocale(() => locale);

			render(ToastHost, { toasts: [toast({ messageKey, params: { name: '\u2068Main\u2069' } })] });

			expect(screen.getByRole('alert').textContent.trim()).toBe(text);
		});

		it('stays until the user closes it', async () => {
			vi.useFakeTimers();
			const params = { name: '\u2068Main\u2069' };
			render(ToastHost, { toasts: [toast({ id: 3, messageKey: 'encoder_stopped', params })] });

			vi.advanceTimersByTime(24 * 60 * 60 * 1000);
			expect(toastClose).not.toHaveBeenCalled();

			await fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
			expect(toastClose).toHaveBeenCalledExactlyOnceWith(3, false);
		});
	});

	describe('closing', () => {
		it('tells the host the toast is dismissed when its close button is clicked', async () => {
			render(ToastHost, { toasts: [toast({ id: 7 })] });

			await fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));

			expect(toastClose).toHaveBeenCalledExactlyOnceWith(7, false);
		});

		it('keeps showing the toast until the host takes it off the list', async () => {
			const { rerender } = render(ToastHost, { toasts: [toast()] });

			await fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
			expect(screen.getByRole('alert')).toBeInTheDocument();

			await rerender({ toasts: [] });
			expect(screen.queryByRole('alert')).not.toBeInTheDocument();
		});

		it('warns when the host does not answer, and keeps the toast', async () => {
			const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
			toastClose.mockRejectedValue(new Error('no IPC'));
			render(ToastHost, { toasts: [toast()] });

			await fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
			await Promise.resolve();

			expect(screen.getByRole('alert')).toBeInTheDocument();
			expect(warn).toHaveBeenCalled();
		});
	});

	describe('closing with the keyboard', () => {
		afterEach(() => {
			vi.restoreAllMocks();
		});

		it('logs nothing when the page takes the focus off the closing toast, which is inert while it slides out', async () => {
			const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
			const error = vi.spyOn(console, 'error').mockImplementation(() => {});
			vi.spyOn(Element.prototype, 'animate').mockImplementation(
				() => ({ onfinish: null, cancel() {}, currentTime: 0 }) as unknown as Animation
			);
			const { rerender } = render(ToastHost, { toasts: [toast({ countdownMs: 15_000 })] });
			const dismiss = screen.getByRole('button', { name: 'Dismiss' });
			dismiss.focus();

			await rerender({ toasts: [] });
			await fireEvent.focusOut(dismiss);

			expect(warn).not.toHaveBeenCalled();
			expect(error).not.toHaveBeenCalled();
		});
	});

	describe('the countdown', () => {
		beforeEach(() => {
			vi.useFakeTimers();
		});

		it('tells the host the toast is dismissed when its countdown ends', () => {
			render(ToastHost, { toasts: [toast({ id: 4, countdownMs: 5000 })] });

			vi.advanceTimersByTime(4999);
			expect(toastClose).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);

			expect(toastClose).toHaveBeenCalledExactlyOnceWith(4, false);
		});

		it('keeps a toast open while the pointer is over it, and counts from the full time once it leaves', async () => {
			render(ToastHost, { toasts: [toast({ id: 4, kind: 'warning', countdownMs: 15_000 })] });

			vi.advanceTimersByTime(14_000);
			await fireEvent.mouseEnter(screen.getByRole('alert'));
			vi.advanceTimersByTime(60_000);
			expect(toastClose).not.toHaveBeenCalled();

			await fireEvent.mouseLeave(screen.getByRole('alert'));
			vi.advanceTimersByTime(14_999);
			expect(toastClose).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);

			expect(toastClose).toHaveBeenCalledExactlyOnceWith(4, false);
		});

		it('keeps a toast with an action until the user answers, even when the pointer enters it', async () => {
			render(ToastHost, {
				toasts: [toast({ kind: 'info', countdownMs: null, actionKey: 'quit_on_air_quit' })]
			});

			await fireEvent.mouseEnter(screen.getByRole('alert'));
			vi.advanceTimersByTime(24 * 60 * 60 * 1000);

			expect(toastClose).not.toHaveBeenCalled();
			expect(screen.getByRole('button', { name: 'Quit' })).toBeInTheDocument();
		});

		it('keeps a toast without a countdown until the user closes it', () => {
			render(ToastHost, { toasts: [toast({ countdownMs: null })] });

			vi.advanceTimersByTime(24 * 60 * 60 * 1000);

			expect(toastClose).not.toHaveBeenCalled();
			expect(screen.getByRole('alert')).toBeInTheDocument();
		});

		it('counts down each toast from when it opened, whatever opens or closes around it', async () => {
			const first = toast({ id: 1, countdownMs: 5000 });
			const second = toast({ id: 2, countdownMs: 5000 });
			const { rerender } = render(ToastHost, { toasts: [first] });

			vi.advanceTimersByTime(3000);
			await rerender({ toasts: [{ ...first }, second] });
			vi.advanceTimersByTime(1000);
			await rerender({ toasts: [{ ...second }] });
			vi.advanceTimersByTime(3999);
			expect(toastClose).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);

			expect(toastClose).toHaveBeenCalledExactlyOnceWith(2, false);
		});
	});

	describe('the action', () => {
		const withAction = () => toast({ id: 9, kind: 'warning', actionKey: 'quit_on_air_quit' });

		it('has no action button unless the toast has an action', () => {
			render(ToastHost, { toasts: [toast()] });

			expect(within(screen.getByRole('alert')).getAllByRole('button')).toHaveLength(1);
		});

		it('labels the action button in the language of the user', () => {
			render(ToastHost, { toasts: [withAction()] });

			expect(screen.getByRole('button', { name: 'Quit' })).toBeInTheDocument();
		});

		it('tells the host the action is clicked, and not that the toast is dismissed', async () => {
			render(ToastHost, { toasts: [withAction()] });

			await fireEvent.click(screen.getByRole('button', { name: 'Quit' }));

			expect(toastClose).toHaveBeenCalledExactlyOnceWith(9, true);
		});
	});
});
