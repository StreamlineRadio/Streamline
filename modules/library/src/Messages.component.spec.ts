import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import Messages from './Messages.svelte';
import type { Notice } from './types';

const info: Notice = { text: 'These 2 songs were already in the list.', isError: false };
const error: Notice = { text: "/music/a can't be read.", isError: true };

function renderMessages(notices: Notice[], persistent: string[] = []) {
	const onclose = vi.fn();
	const rendered = render(Messages, { persistent, notices, onclose });
	return { ...rendered, onclose };
}

const box = () => screen.getByRole('status');
const dismiss = () => screen.getByRole('button', { name: 'Dismiss' });
const ring = () => document.querySelector('.message-ring');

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

	it('keeps the box and the place of the dismiss button with nothing to say', () => {
		renderMessages([]);

		expect(box()).toHaveTextContent(/^\s*$/);
		expect(screen.queryByRole('button', { name: 'Dismiss' })).not.toBeInTheDocument();
		expect(box().parentElement?.children).toHaveLength(2);
	});

	it('closes when the dismiss button is clicked', async () => {
		const { onclose } = renderMessages([info]);

		await fireEvent.click(dismiss());

		expect(onclose).toHaveBeenCalledOnce();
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
			const { onclose } = renderMessages([info]);
			await tick();

			vi.advanceTimersByTime(7_999);
			expect(onclose).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);

			expect(onclose).toHaveBeenCalledOnce();
		});

		it('closes an error after 15 seconds, also when it comes with a notice', async () => {
			const { onclose } = renderMessages([info, error]);
			await tick();

			vi.advanceTimersByTime(14_999);
			expect(onclose).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);

			expect(onclose).toHaveBeenCalledOnce();
		});

		it('never closes a problem that lasts, which goes when its cause does', async () => {
			const { onclose } = renderMessages([], ['The disk with these files is missing.']);
			await tick();

			vi.advanceTimersByTime(24 * 60 * 60 * 1000);

			expect(onclose).not.toHaveBeenCalled();
			expect(box()).toHaveTextContent('The disk with these files is missing.');
			expect(ring()).toBeNull();
		});

		it('starts over from the full time with a new notice', async () => {
			const { onclose, rerender } = renderMessages([info]);
			await tick();
			vi.advanceTimersByTime(7_000);

			await rerender({ notices: [{ ...info }] });
			vi.advanceTimersByTime(7_999);
			expect(onclose).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);

			expect(onclose).toHaveBeenCalledOnce();
		});

		it('holds while the pointer is over the messages, and starts over from the full time when it leaves', async () => {
			const { onclose } = renderMessages([error]);
			await tick();
			vi.advanceTimersByTime(14_000);

			await fireEvent.mouseEnter(box().parentElement!);
			vi.advanceTimersByTime(24 * 60 * 60 * 1000);
			expect(onclose).not.toHaveBeenCalled();

			await fireEvent.mouseLeave(box().parentElement!);
			vi.advanceTimersByTime(14_999);
			expect(onclose).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);

			expect(onclose).toHaveBeenCalledOnce();
		});

		it('holds while the keyboard focus is inside, and starts over from the full time when it leaves', async () => {
			const { onclose } = renderMessages([info]);
			await tick();
			vi.advanceTimersByTime(7_000);

			dismiss().focus();
			await tick();
			vi.advanceTimersByTime(24 * 60 * 60 * 1000);
			expect(onclose).not.toHaveBeenCalled();

			dismiss().blur();
			await tick();
			vi.advanceTimersByTime(7_999);
			expect(onclose).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);

			expect(onclose).toHaveBeenCalledOnce();
		});

		it('stops holding when the button that has the focus goes away, as WebKit sends no focusout for it, so the next notice counts down', async () => {
			const { onclose, rerender } = renderMessages([info]);
			await tick();
			dismiss().focus();
			await tick();

			await rerender({ notices: [] });
			await tick();
			expect(document.activeElement).toBe(document.body);
			await rerender({ notices: [{ ...info }] });
			await tick();
			vi.advanceTimersByTime(8_000);

			expect(onclose).toHaveBeenCalledOnce();
		});

		it('holds while either the pointer is over the messages or the focus is inside them', async () => {
			const { onclose } = renderMessages([info]);
			await tick();

			dismiss().focus();
			await fireEvent.mouseEnter(box().parentElement!);
			dismiss().blur();
			await tick();
			vi.advanceTimersByTime(24 * 60 * 60 * 1000);

			expect(onclose).not.toHaveBeenCalled();
		});

		it('runs the ring for the time of the notice, holds it full while held, and runs it again when released', async () => {
			renderMessages([error]);
			await tick();
			expect(ring()?.getAttribute('style')).toContain('animation-duration: 15000ms');
			expect(ring()).toHaveStyle({ animationPlayState: 'running' });

			await fireEvent.mouseEnter(box().parentElement!);
			expect(ring()).toHaveStyle({ animationPlayState: 'paused' });

			await fireEvent.mouseLeave(box().parentElement!);
			expect(ring()).toHaveStyle({ animationPlayState: 'running' });
		});

		it('takes the press of the first click on the dismiss button: nothing under it is replaced when the focus enters', async () => {
			renderMessages([info]);
			await tick();
			const takesPress = [dismiss(), ...dismiss().querySelectorAll('*')].filter(
				(element) => !element.closest('.pointer-events-none')
			);

			await fireEvent.mouseEnter(box().parentElement!);
			dismiss().focus();
			await tick();

			for (const element of takesPress) {
				expect(element).toBeInTheDocument();
			}
			expect(ring()?.closest('svg')).toHaveClass('pointer-events-none');
		});

		describe('while the window is not visible', () => {
			const showWindow = (visibilityState: DocumentVisibilityState) => {
				vi.spyOn(document, 'visibilityState', 'get').mockReturnValue(visibilityState);
				document.dispatchEvent(new Event('visibilitychange'));
			};

			it('stops counting down when the window is hidden, and counts from the full time when it is shown again', async () => {
				const { onclose } = renderMessages([info]);
				await tick();
				vi.advanceTimersByTime(7_000);

				showWindow('hidden');
				await tick();
				vi.advanceTimersByTime(24 * 60 * 60 * 1000);
				expect(onclose).not.toHaveBeenCalled();

				showWindow('visible');
				await tick();
				vi.advanceTimersByTime(7_999);
				expect(onclose).not.toHaveBeenCalled();
				vi.advanceTimersByTime(1);

				expect(onclose).toHaveBeenCalledOnce();
			});

			it('does not start counting down in a window that is hidden', async () => {
				vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden');
				const { onclose } = renderMessages([error]);
				await tick();

				vi.advanceTimersByTime(24 * 60 * 60 * 1000);
				expect(onclose).not.toHaveBeenCalled();

				showWindow('visible');
				await tick();
				vi.advanceTimersByTime(15_000);

				expect(onclose).toHaveBeenCalledOnce();
			});
		});

		it('shows the ring around the dismiss button only while a notice counts down', async () => {
			const { rerender } = renderMessages([info]);
			await tick();
			expect(ring()).not.toBeNull();

			await rerender({ notices: [] });

			expect(ring()).toBeNull();
		});
	});
});
