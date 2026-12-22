import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import Messages from './Messages.svelte';
import type { Notice } from './types';

const info: Notice = { id: 1, text: 'These 2 songs were already in the list.', isError: false };
const error: Notice = { id: 2, text: "/music/a can't be read.", isError: true };
const laterInfo: Notice = { id: 3, text: 'There are no songs in what you added.', isError: false };

function renderMessages(notices: Notice[], persistent: string[] = []) {
	const onexpire = vi.fn();
	const ondismiss = vi.fn();
	const rendered = render(Messages, { persistent, notices, onexpire, ondismiss });
	return { ...rendered, onexpire, ondismiss };
}

const box = () => screen.getByRole('status');
const hold = () => box().parentElement!;
const dismiss = () => screen.getByRole('button', { name: 'Dismiss' });
const rings = () => [...document.querySelectorAll('.message-ring')];

describe('Messages', () => {
	it('shows the lines of the problems that last and of the notices, in that order', () => {
		renderMessages([info, error], ['The disk with these files is missing.']);

		const lines = [...box().querySelectorAll('p')];
		expect(lines.map((line) => line.textContent)).toEqual([
			'The disk with these files is missing.',
			info.text,
			error.text
		]);
		expect(lines[0]).toHaveClass('text-danger-300');
		expect(lines[1]).toHaveClass('text-primary-200');
		expect(lines[2]).toHaveClass('text-danger-300');
	});

	it('lets the text of a problem and of an error be selected, and no other text', () => {
		renderMessages([info, error], ['The disk with these files is missing.']);

		const [problem, notice, failure] = [...box().querySelectorAll('p')];
		expect(problem).toHaveClass('select-text');
		expect(notice).not.toHaveClass('select-text');
		expect(failure).toHaveClass('select-text');
	});

	it('keeps the box and the place of the dismiss button with nothing to say', () => {
		renderMessages([]);

		expect(box()).toHaveTextContent(/^\s*$/);
		expect(screen.queryByRole('button', { name: 'Dismiss' })).not.toBeInTheDocument();
		expect(hold().children).toHaveLength(2);
	});

	it('dismisses every notice when the dismiss button is clicked', async () => {
		const { ondismiss, onexpire } = renderMessages([info, error]);

		await fireEvent.click(dismiss());

		expect(ondismiss).toHaveBeenCalledOnce();
		expect(onexpire).not.toHaveBeenCalled();
	});

	describe('the countdown', () => {
		beforeEach(() => {
			vi.useFakeTimers();
		});

		afterEach(() => {
			vi.useRealTimers();
			vi.restoreAllMocks();
		});

		it('closes a notice after 8 seconds', async () => {
			const { onexpire } = renderMessages([info]);
			await tick();

			vi.advanceTimersByTime(7_999);
			expect(onexpire).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);

			expect(onexpire).toHaveBeenCalledExactlyOnceWith(info);
		});

		it('closes an error after 15 seconds', async () => {
			const { onexpire } = renderMessages([error]);
			await tick();

			vi.advanceTimersByTime(14_999);
			expect(onexpire).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);

			expect(onexpire).toHaveBeenCalledExactlyOnceWith(error);
		});

		it('gives each notice its own countdown', async () => {
			const { onexpire } = renderMessages([error, info]);
			await tick();

			vi.advanceTimersByTime(8_000);
			expect(onexpire.mock.calls).toEqual([[info]]);
			vi.advanceTimersByTime(6_999);
			expect(onexpire.mock.calls).toEqual([[info]]);
			vi.advanceTimersByTime(1);

			expect(onexpire.mock.calls).toEqual([[info], [error]]);
		});

		it('counts a notice that comes later from its own start, and leaves the others alone', async () => {
			const { onexpire, rerender } = renderMessages([info]);
			await tick();
			vi.advanceTimersByTime(5_000);

			await rerender({ notices: [info, laterInfo] });
			vi.advanceTimersByTime(2_999);
			expect(onexpire).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);
			expect(onexpire.mock.calls).toEqual([[info]]);

			vi.advanceTimersByTime(4_999);
			expect(onexpire.mock.calls).toEqual([[info]]);
			vi.advanceTimersByTime(1);
			expect(onexpire.mock.calls).toEqual([[info], [laterInfo]]);
		});

		it('never closes a problem that lasts, which goes when its cause does', async () => {
			const { onexpire } = renderMessages([], ['The disk with these files is missing.']);
			await tick();

			vi.advanceTimersByTime(24 * 60 * 60 * 1000);

			expect(onexpire).not.toHaveBeenCalled();
			expect(box()).toHaveTextContent('The disk with these files is missing.');
			expect(rings()).toHaveLength(0);
		});

		it('holds while the pointer is over the messages, and starts every notice over from the full time when it leaves', async () => {
			const { onexpire } = renderMessages([error, info]);
			await tick();
			vi.advanceTimersByTime(7_000);

			await fireEvent.mouseEnter(hold());
			vi.advanceTimersByTime(24 * 60 * 60 * 1000);
			expect(onexpire).not.toHaveBeenCalled();

			await fireEvent.mouseLeave(hold());
			vi.advanceTimersByTime(7_999);
			expect(onexpire).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);
			expect(onexpire.mock.calls).toEqual([[info]]);
			vi.advanceTimersByTime(7_000);

			expect(onexpire.mock.calls).toEqual([[info], [error]]);
		});

		it('holds while the keyboard focus is inside, and starts over from the full time when it leaves', async () => {
			const { onexpire } = renderMessages([info]);
			await tick();
			vi.advanceTimersByTime(7_000);

			dismiss().focus();
			await tick();
			vi.advanceTimersByTime(24 * 60 * 60 * 1000);
			expect(onexpire).not.toHaveBeenCalled();

			dismiss().blur();
			await tick();
			vi.advanceTimersByTime(7_999);
			expect(onexpire).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);

			expect(onexpire).toHaveBeenCalledExactlyOnceWith(info);
		});

		it('stops holding when the button that has the focus goes away, as WebKit sends no focusout for it, so the next notice counts down', async () => {
			const { onexpire, rerender } = renderMessages([info]);
			await tick();
			dismiss().focus();
			await tick();

			await rerender({ notices: [] });
			await tick();
			expect(document.activeElement).toBe(document.body);
			await rerender({ notices: [laterInfo] });
			await tick();
			vi.advanceTimersByTime(8_000);

			expect(onexpire).toHaveBeenCalledExactlyOnceWith(laterInfo);
		});

		it('holds while either the pointer is over the messages or the focus is inside them', async () => {
			const { onexpire } = renderMessages([info]);
			await tick();

			dismiss().focus();
			await fireEvent.mouseEnter(hold());
			dismiss().blur();
			await tick();
			vi.advanceTimersByTime(24 * 60 * 60 * 1000);

			expect(onexpire).not.toHaveBeenCalled();
		});

		it('shows a ring for each notice that runs for its time, holds it full while held, and runs it again when released', async () => {
			renderMessages([error, info]);
			await tick();
			expect(rings().map((ring) => ring.getAttribute('style'))).toEqual([
				expect.stringContaining('animation-duration: 15000ms'),
				expect.stringContaining('animation-duration: 8000ms')
			]);
			expect(rings()[0].getAttribute('style')).toContain('animation-play-state: running');

			await fireEvent.mouseEnter(hold());
			expect(rings()[0].getAttribute('style')).toContain('animation-play-state: paused');
			expect(rings()[1].getAttribute('style')).toContain('animation-play-state: paused');

			await fireEvent.mouseLeave(hold());
			expect(rings()[0].getAttribute('style')).toContain('animation-play-state: running');
		});

		it('keeps the ring of a notice where it is when another notice goes', async () => {
			const { rerender } = renderMessages([error, info]);
			await tick();
			const ofError = rings()[0];

			await rerender({ notices: [error] });

			expect(rings()).toHaveLength(1);
			expect(rings()[0]).toBe(ofError);
		});

		describe('while the window is not visible', () => {
			const showWindow = (visibilityState: DocumentVisibilityState) => {
				vi.spyOn(document, 'visibilityState', 'get').mockReturnValue(visibilityState);
				document.dispatchEvent(new Event('visibilitychange'));
			};

			it('stops counting down when the window is hidden, and counts from the full time when it is shown again', async () => {
				const { onexpire } = renderMessages([info]);
				await tick();
				vi.advanceTimersByTime(7_000);

				showWindow('hidden');
				await tick();
				vi.advanceTimersByTime(24 * 60 * 60 * 1000);
				expect(onexpire).not.toHaveBeenCalled();

				showWindow('visible');
				await tick();
				vi.advanceTimersByTime(7_999);
				expect(onexpire).not.toHaveBeenCalled();
				vi.advanceTimersByTime(1);

				expect(onexpire).toHaveBeenCalledExactlyOnceWith(info);
			});

			it('does not start counting down in a window that is hidden', async () => {
				vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden');
				const { onexpire } = renderMessages([error]);
				await tick();

				vi.advanceTimersByTime(24 * 60 * 60 * 1000);
				expect(onexpire).not.toHaveBeenCalled();

				showWindow('visible');
				await tick();
				vi.advanceTimersByTime(15_000);

				expect(onexpire).toHaveBeenCalledExactlyOnceWith(error);
			});
		});
	});
});
