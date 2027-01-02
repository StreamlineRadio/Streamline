import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { describe, expect, it, vi } from 'vitest';
import DelaySettings from './DelaySettings.svelte';
import { m } from './paraglide/messages.js';

function renderDelay(extra: Record<string, unknown> = {}) {
	const actions = {
		ontry: vi.fn(),
		onunsaved: vi.fn(),
		onsave: vi.fn(() => Promise.resolve()),
		oncancel: vi.fn()
	};
	const rendered = render(DelaySettings, { savedMs: 9, longestMs: 500, ...actions, ...extra });
	return { ...rendered, ...actions };
}

const slider = () => screen.getByRole('slider', { name: 'Delay' }) as HTMLInputElement;
const field = () =>
	screen.getByRole('spinbutton', { name: 'Delay in milliseconds' }) as HTMLInputElement;
const button = (name: string) => screen.getByRole('button', { name }) as HTMLButtonElement;
const enter = (input: HTMLInputElement, value: string) =>
	fireEvent.input(input, { target: { value } });

describe('DelaySettings', () => {
	it('shows the saved delay, in whole milliseconds up to the longest one', () => {
		const { onunsaved } = renderDelay();

		for (const input of [slider(), field()]) {
			expect(input.value).toBe('9');
			expect([input.min, input.max, input.step]).toEqual(['0', '500', '1']);
		}
		expect(slider()).toHaveAttribute('aria-valuetext', '9 ms');
		expect(screen.getByText(m.local_output_delay_unit())).toBeVisible();
		expect(onunsaved).toHaveBeenLastCalledWith(false);
	});

	it('lets the user hear every step of the slider and every number', async () => {
		const { ontry, onunsaved, onsave } = renderDelay();

		await enter(slider(), '20');
		await enter(slider(), '21');
		expect(field().value).toBe('21');
		await enter(field(), '300');
		expect(slider().value).toBe('300');

		expect(ontry.mock.calls).toEqual([[20], [21], [300]]);
		expect(onunsaved).toHaveBeenLastCalledWith(true);
		expect(onsave).not.toHaveBeenCalled();
		await enter(field(), '9');
		expect(onunsaved).toHaveBeenLastCalledWith(false);
	});

	it('saves what the user hears', async () => {
		const { onsave, rerender, onunsaved } = renderDelay();
		await enter(slider(), '20');

		await fireEvent.click(button('Save'));
		expect(onsave).toHaveBeenCalledExactlyOnceWith(20);

		await rerender({ savedMs: 20 });
		expect(onunsaved).toHaveBeenLastCalledWith(false);
		expect(slider().value).toBe('20');
	});

	it('cancels without a save', async () => {
		const { oncancel, onsave } = renderDelay();
		await enter(slider(), '20');

		await fireEvent.click(button('Cancel'));

		expect(oncancel).toHaveBeenCalledOnce();
		expect(onsave).not.toHaveBeenCalled();
	});

	it.each(['501', '-1', '2.5', ''])('does not play or save "%s", and says why', async (wrong) => {
		const { ontry, onsave, onunsaved } = renderDelay();

		await enter(field(), wrong);
		expect(onunsaved).toHaveBeenLastCalledWith(true);
		expect(screen.getByRole('alert')).toHaveTextContent('');
		await fireEvent.change(field());
		expect(screen.getByRole('alert')).toHaveTextContent('Enter a whole number from 0 to 500.');
		expect(field()).toHaveAttribute('aria-invalid', 'true');
		await fireEvent.click(button('Save'));

		expect(document.activeElement).toBe(field());
		expect(ontry).not.toHaveBeenCalled();
		expect(onsave).not.toHaveBeenCalled();
		expect(slider().value).toBe('9');
		await enter(field(), '12');
		expect(screen.getByRole('alert')).toHaveTextContent('');
		expect(ontry).toHaveBeenCalledExactlyOnceWith(12);
	});

	it('says so when the delay was not saved, and keeps what the user chose', async () => {
		const onsave = vi.fn(() => Promise.reject(new Error('the window is gone')));
		renderDelay({ onsave });
		await enter(slider(), '20');

		await fireEvent.click(button('Save'));
		await tick();

		expect(screen.getByRole('alert')).toHaveTextContent("Couldn't save the delay. Try again.");
		expect(slider().value).toBe('20');
		expect(field()).not.toHaveAttribute('aria-invalid');
	});

	it('has nothing to change while there is no output, and Cancel still closes it', () => {
		renderDelay({ savedMs: undefined });

		expect([slider(), field(), button('Save')].every((control) => control.disabled)).toBe(true);
		expect(button('Cancel').disabled).toBe(false);
	});

	it('starts on the slider when the dialog gives its place the focus', async () => {
		const place = document.body.appendChild(document.createElement('div'));
		place.tabIndex = -1;
		const rendered = render(
			DelaySettings,
			{
				savedMs: 9,
				longestMs: 500,
				ontry: vi.fn(),
				onunsaved: vi.fn(),
				onsave: vi.fn(() => Promise.resolve()),
				oncancel: vi.fn()
			},
			{ baseElement: place }
		);
		place.focus();
		await tick();
		expect(document.activeElement).toBe(slider());
		rendered.unmount();
		place.remove();
	});
});
