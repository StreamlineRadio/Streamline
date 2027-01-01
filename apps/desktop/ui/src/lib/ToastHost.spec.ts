import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { overwriteGetLocale } from '../paraglide/runtime.js';
import type { ModuleMessage, ModuleMessages, OpenToast, ToastKind } from './bindings';
import ToastHost from './ToastHost.svelte';

const { moduleMessageClose, toastClose } = vi.hoisted(() => ({
	moduleMessageClose: vi.fn(async () => null),
	toastClose: vi.fn()
}));

vi.mock('./bindings', () => ({ commands: { moduleMessageClose, toastClose } }));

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
		expect(screen.getByText('second').closest('[data-toast-id]')).toHaveClass('invisible');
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

	describe('the messages of plugins without a window', () => {
		const LOGGER = 'com.alice.logger';
		const own = (id: number) => toast({ id, messageKey: `own ${id}`, params: {} });
		const message = (id: number, overrides: Partial<ModuleMessage> = {}): ModuleMessage => ({
			id,
			lastSaid: id,
			kind: 'info',
			text: `message ${id}`,
			countdownMs: 8_000,
			...overrides
		});
		const from = (name: string, ...open: ModuleMessage[]): ModuleMessages => ({
			moduleId: `com.alice.${name.toLowerCase()}`,
			name: { en: name },
			open
		});
		const logger = (...ids: number[]) => from('Logger', ...ids.map((id) => message(id)));
		const saidAgain = (id: number, lastSaid: number) => message(id, { lastSaid });
		const shownTexts = () =>
			screen
				.queryAllByRole('alert')
				.map((alert) => alert.textContent?.replace(/\s+/g, ' ').trim().replaceAll('message ', ''));
		const waitingCount = () => screen.queryByText(/^\+\d+$/);
		const dismissOf = (text: string) => {
			const alert = screen.getByText(text).closest<HTMLElement>('[role=alert]')!;
			return within(alert).getByRole('button', { name: 'Dismiss' });
		};
		const placeOf = (text: string) => screen.getByText(text).closest('[data-toast-id]');

		/** jsdom has no layout: every message is as high as `heightOf` says, and its text longer than
		 * its box. */
		function stubLayout(heightOf: (element: HTMLElement) => number) {
			const observers = new Set<() => void>();
			vi.stubGlobal(
				'ResizeObserver',
				class {
					#callback: () => void;
					constructor(callback: () => void) {
						this.#callback = callback;
					}
					observe() {
						observers.add(this.#callback);
					}
					disconnect() {
						observers.delete(this.#callback);
					}
				}
			);
			vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockImplementation(function (
				this: HTMLElement
			) {
				return heightOf(this);
			});
			vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(40);
			vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockReturnValue(274);
			return async () => {
				for (const resized of [...observers]) {
					resized();
					await tick();
				}
			};
		}

		beforeEach(() => {
			vi.useFakeTimers();
			moduleMessageClose.mockClear();
		});

		afterEach(() => {
			overwriteGetLocale(() => 'en');
			vi.unstubAllGlobals();
			vi.restoreAllMocks();
		});

		it('show among those of the app, in the order they came, with the name in front', () => {
			render(ToastHost, {
				toasts: [own(1), own(4)],
				messagesByModule: [from('Wall', message(3)), logger(2, 5)]
			});

			expect(shownTexts()).toEqual(['Logger: 5', 'own 4', 'Wall: 3', 'Logger: 2', 'own 1']);
		});

		it('have the name in the language of the user', () => {
			overwriteGetLocale(() => 'nl');
			const name = { en: 'Jingles', nl: 'Deuntjes' };
			render(ToastHost, { toasts: [], messagesByModule: [{ ...logger(1), name }] });

			expect(shownTexts()).toEqual(['Deuntjes: 1']);
		});

		it('say the id of the plugin at its name, which the keyboard reaches', () => {
			render(ToastHost, { toasts: [], messagesByModule: [logger(1)] });

			const name = screen.getByRole('button', { name: 'Logger' });
			expect(name).toHaveAccessibleDescription(LOGGER);
			expect(screen.getByRole('tooltip', { hidden: true })).toHaveTextContent(LOGGER);
			expect(name.tabIndex).toBe(0);
		});

		it('show their text as it is, never as HTML', () => {
			const text = '<img src="x" onerror="alert(1)"> <b>bold</b>';
			render(ToastHost, {
				toasts: [],
				messagesByModule: [from('Logger', message(1, { text }))]
			});

			const alert = screen.getByRole('alert');
			expect(alert).toHaveTextContent(text);
			expect(alert.querySelector('img, b')).toBeNull();
		});

		it('are the 3 newest of each plugin, with a count of the others', async () => {
			const { rerender } = render(ToastHost, {
				toasts: [own(1)],
				messagesByModule: [logger(2, 3, 4, 5, 6), from('Wall', message(7))]
			});
			expect(shownTexts()).toEqual(['Wall: 7', 'Logger: 6', 'Logger: 5', 'Logger: 4', 'own 1']);
			expect(waitingCount()).toHaveTextContent('+2');

			await rerender({ messagesByModule: [logger(2, 3, 4, 6), from('Wall', message(7))] });

			expect(shownTexts()).toEqual(['Wall: 7', 'Logger: 6', 'Logger: 4', 'Logger: 3', 'own 1']);
			expect(waitingCount()).toHaveTextContent('+1');
		});

		it('wait while there is no room for them, and never take that of the app', async () => {
			// For three messages of 1 line.
			vi.stubGlobal('innerHeight', 274);
			const messagesByModule = [logger(3, 5, 6), from('Wall', message(7))];
			const { rerender } = render(ToastHost, { toasts: [own(1)], messagesByModule });
			expect(shownTexts()).toEqual(['Wall: 7', 'Logger: 6', 'own 1']);
			expect(waitingCount()).toHaveTextContent('+2');

			await rerender({ toasts: [own(1), own(8)] });
			expect(shownTexts()).toEqual(['own 8', 'Wall: 7', 'own 1']);

			await rerender({ toasts: [own(1), own(8), own(9), own(10)] });
			expect(shownTexts()).toEqual(['own 10', 'own 9', 'own 8', 'own 1']);
			expect(waitingCount()).toHaveTextContent('+4');
		});

		it('come to the front when the plugin says one that waits again', async () => {
			const { rerender } = render(ToastHost, {
				toasts: [own(1)],
				messagesByModule: [logger(2, 3, 4, 5)]
			});

			await rerender({
				messagesByModule: [from('Logger', message(3), message(4), message(5), saidAgain(2, 6))]
			});

			expect(shownTexts()).toEqual(['Logger: 2', 'Logger: 5', 'Logger: 4', 'own 1']);
			expect(waitingCount()).toHaveTextContent('+1');
		});

		it('come to the front too where fewer fit', async () => {
			// For two messages of 1 line.
			vi.stubGlobal('innerHeight', 220);
			const { rerender } = render(ToastHost, { toasts: [], messagesByModule: [logger(1, 2, 3)] });
			expect(shownTexts()).toEqual(['Logger: 3', 'Logger: 2']);

			await rerender({
				messagesByModule: [from('Logger', message(2), message(3), saidAgain(1, 4))]
			});

			expect(shownTexts()).toEqual(['Logger: 1', 'Logger: 3']);
		});

		it('keep their place when the plugin says one that shows again, and stay longest', async () => {
			const { rerender } = render(ToastHost, { toasts: [], messagesByModule: [logger(1, 2, 3)] });

			await rerender({
				messagesByModule: [from('Logger', message(2), message(3), saidAgain(1, 4))]
			});
			expect(shownTexts()).toEqual(['Logger: 3', 'Logger: 2', 'Logger: 1']);

			await rerender({
				messagesByModule: [from('Logger', message(2), message(3), saidAgain(1, 4), message(5))]
			});
			expect(shownTexts()).toEqual(['Logger: 5', 'Logger: 3', 'Logger: 1']);
		});

		it('stay under the pointer when the plugin says more, and one of them again', async () => {
			const { container, rerender } = render(ToastHost, {
				toasts: [],
				messagesByModule: [logger(1, 2, 3)]
			});
			await fireEvent.pointerOver(container.firstElementChild!);

			await rerender({ messagesByModule: [logger(1, 2, 3, 4)] });
			await rerender({
				messagesByModule: [from('Logger', message(2), message(3), message(4), saidAgain(1, 5))]
			});
			expect(shownTexts()).toEqual(['Logger: 3', 'Logger: 2', 'Logger: 1']);
			expect(waitingCount()).toHaveTextContent('+1');

			await fireEvent.click(dismissOf('message 1'));
			expect(moduleMessageClose).toHaveBeenCalledExactlyOnceWith(LOGGER, 1);
		});

		it('stay as they are when another comes, or when one of them is said again', async () => {
			// For six messages of 1 line.
			vi.stubGlobal('innerHeight', 436);
			const layout = stubLayout(() => 46);
			const { rerender } = render(ToastHost, {
				toasts: [],
				messagesByModule: [logger(1, 3, 5), from('Wall', message(2), message(4))]
			});
			await layout();
			const oldest = placeOf('message 1');

			const wall = from('Wall', message(2), message(4), message(6));
			await rerender({ messagesByModule: [logger(1, 3, 5), wall] });
			expect(placeOf('message 1')).toBe(oldest);
			await layout();
			const places = [1, 2, 3, 4, 5, 6].map((id) => placeOf(`message ${id}`));

			await rerender({
				messagesByModule: [from('Logger', message(1), message(3), saidAgain(5, 7)), wall]
			});

			expect([1, 2, 3, 4, 5, 6].map((id) => placeOf(`message ${id}`))).toEqual(places);
			expect(waitingCount()).not.toBeInTheDocument();
		});

		it('keep the one with the keyboard focus, whatever the plugin sends after it', async () => {
			const { rerender } = render(ToastHost, { toasts: [], messagesByModule: [logger(1, 2)] });
			const name = within(screen.getAllByRole('alert')[1]).getByRole('button', { name: 'Logger' });
			name.focus();

			await rerender({ messagesByModule: [logger(1, 2, 3, 4, 5)] });
			expect(shownTexts()).toEqual(['Logger: 5', 'Logger: 4', 'Logger: 1']);
			expect(name).toHaveFocus();

			// A browser lets the page redraw before the focus is on the next button.
			await fireEvent.focusOut(name, { relatedTarget: dismissOf('message 1') });
			expect(shownTexts()).toEqual(['Logger: 5', 'Logger: 4', 'Logger: 1']);

			await fireEvent.focusOut(name, { relatedTarget: document.body });
			expect(shownTexts()).toEqual(['Logger: 5', 'Logger: 4', 'Logger: 3']);
		});

		it('leave an opened one open when one of the app needs its room', async () => {
			vi.stubGlobal('innerHeight', 450);
			const layout = stubLayout((element) =>
				element.querySelector('[aria-expanded=true]') ? 300 : 66
			);
			const { rerender } = render(ToastHost, { toasts: [], messagesByModule: [logger(1)] });
			await layout();
			const arrow = screen.getByRole('button', { name: 'Show the whole message' });
			arrow.focus();
			await fireEvent.click(arrow);
			await layout();

			await rerender({ toasts: [own(2)] });
			await layout();
			expect(shownTexts()).toEqual(['own 2', 'Logger: 1']);
			expect(arrow).toHaveFocus();
			expect(arrow).toHaveAttribute('aria-expanded', 'true');

			// Not even 2 lines fit under these.
			await rerender({ toasts: [own(2), own(3), own(4), own(5)] });
			await layout();
			expect(shownTexts()).toEqual(['own 5', 'own 4', 'own 3', 'own 2']);
		});

		it('close when the user or the countdown says so, and not as one of the app', async () => {
			render(ToastHost, {
				toasts: [],
				messagesByModule: [from('Logger', message(1), message(2, { countdownMs: 15_000 }))]
			});

			vi.advanceTimersByTime(7_999);
			expect(moduleMessageClose).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);
			expect(moduleMessageClose.mock.calls).toEqual([[LOGGER, 1]]);

			await fireEvent.click(dismissOf('message 2'));
			expect(moduleMessageClose).toHaveBeenLastCalledWith(LOGGER, 2);
			expect(toastClose).not.toHaveBeenCalled();
		});

		it('start their time again when the plugin says the same, also under the pointer', async () => {
			const { container, rerender } = render(ToastHost, {
				toasts: [own(1)],
				messagesByModule: [logger(2)]
			});
			await fireEvent.pointerOver(container.firstElementChild!);

			vi.advanceTimersByTime(7_000);
			await rerender({ messagesByModule: [from('Logger', saidAgain(2, 3))] });
			vi.advanceTimersByTime(7_999);
			expect(moduleMessageClose).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);
			expect(moduleMessageClose).toHaveBeenCalledOnce();
		});

		it('go when the plugin stops, and leave the others where they are under the pointer', async () => {
			const { container, rerender } = render(ToastHost, {
				toasts: [own(1)],
				messagesByModule: [logger(2, 4), from('Wall', message(3))]
			});
			await fireEvent.pointerOver(container.firstElementChild!);

			await rerender({ messagesByModule: [from('Wall', message(3))] });
			expect(shownTexts()).toEqual(['Logger: 4', 'Wall: 3', 'Logger: 2', 'own 1']);
			for (const text of ['message 4', 'message 2']) {
				expect(placeOf(text)).toHaveClass('invisible');
			}

			await fireEvent.pointerLeave(container.firstElementChild!);
			expect(shownTexts()).toEqual(['Wall: 3', 'own 1']);
		});
	});
});
