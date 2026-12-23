import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import WindowSettings from './WindowSettings.svelte';
import type { ShownSetting } from './window-settings';

const settings: ShownSetting[] = [
	{ key: 'askBeforeRemoving', label: 'Ask before removing', value: true, own: false },
	{ key: 'showTips', label: 'Show tips', value: false, own: false }
];
const sharedSetting: ShownSetting = {
	shared: true,
	key: 'ui.snapWindows',
	label: 'Snap windows',
	value: true,
	own: false
};
const withOwn = (...keys: string[]) =>
	settings.map((setting) => ({ ...setting, own: keys.includes(setting.key) }));

const onchange = vi.fn<(key: string, value: boolean) => Promise<void>>();
const onreset = vi.fn<(key: string) => Promise<void>>();
const onmakedefault = vi.fn<() => Promise<void>>();
const onuseforall = vi.fn<() => Promise<void>>();
const onclose = vi.fn();

function open(overrides: Partial<Parameters<typeof WindowSettings>[1]> = {}) {
	return render(WindowSettings, {
		windowTitle: 'Library: A',
		settings,
		onchange,
		onreset,
		onmakedefault,
		onuseforall,
		onclose,
		...overrides
	});
}

const switchOf = (label: string | RegExp) => screen.getByRole('switch', { name: label });
const rowOf = (label: string | RegExp) => {
	const row = switchOf(label).closest('li');
	if (!row) throw new Error(`no row for ${label}`);
	return row;
};
const marksIn = (row: HTMLElement) =>
	within(row).queryAllByRole('img', { name: 'This window has its own value' });
const resetIn = (row: HTMLElement) =>
	within(row).queryByRole('button', { name: /^Reset to default/ });
const saveFailure = () => screen.getByRole('alert');
const saveFailureText = () => (saveFailure().textContent ?? '').trim();

describe('WindowSettings', () => {
	beforeEach(() => {
		onchange.mockReset();
		onchange.mockResolvedValue(undefined);
		onreset.mockReset();
		onreset.mockResolvedValue(undefined);
		onmakedefault.mockReset();
		onmakedefault.mockResolvedValue(undefined);
		onuseforall.mockReset();
		onuseforall.mockResolvedValue(undefined);
		onclose.mockReset();
	});

	describe('showing the settings', () => {
		it('is a dialog titled Settings, with the title of the window above it', () => {
			open();

			const dialog = screen.getByRole('dialog', { name: 'Settings' });
			expect(dialog).toHaveTextContent('Library: A');
		});

		it('has a switch for each setting, set as the setting is', () => {
			open();

			expect(switchOf('Ask before removing')).toBeChecked();
			expect(switchOf('Show tips')).not.toBeChecked();
		});

		it('moves focus to the first switch, so the keyboard works at once', () => {
			open();

			expect(switchOf('Ask before removing')).toHaveFocus();
		});

		it('follows a setting that changes while it is open', async () => {
			const { rerender } = open();

			await rerender({ settings: [{ ...settings[0], value: false }, settings[1]] });

			expect(switchOf('Ask before removing')).not.toBeChecked();
		});
	});

	describe('closing', () => {
		it('closes with the close button', async () => {
			open();

			await fireEvent.click(screen.getByRole('button', { name: 'Close' }));

			expect(onclose).toHaveBeenCalledOnce();
		});

		it('closes with Escape', async () => {
			open();

			await fireEvent.keyDown(window, { key: 'Escape' });

			expect(onclose).toHaveBeenCalledOnce();
		});
	});

	describe('changing a setting', () => {
		it('reports the setting and its new value', async () => {
			open();

			await fireEvent.click(switchOf('Show tips'));

			expect(onchange).toHaveBeenCalledExactlyOnceWith('showTips', true);
		});

		it('says nothing while the save works', async () => {
			open();

			await fireEvent.click(switchOf('Show tips'));

			expect(saveFailureText()).toBe('');
		});

		it('puts the switch back and says the setting could not be saved when the save fails', async () => {
			onchange.mockRejectedValue(new Error('no IPC'));
			vi.spyOn(console, 'warn').mockImplementation(() => {});
			open();

			await fireEvent.click(switchOf('Show tips'));

			await waitFor(() => expect(switchOf('Show tips')).not.toBeChecked());
			expect(saveFailure()).toHaveTextContent("Couldn't save the setting. Try again.");
			expect(saveFailure()).toHaveClass('select-text');
		});

		it('shows what the window says after two saves in a row fail, not what the setting was at a click', async () => {
			const failures: Array<(error: Error) => void> = [];
			onchange.mockImplementation(
				() => new Promise<void>((_resolve, reject) => failures.push(reject))
			);
			vi.spyOn(console, 'warn').mockImplementation(() => {});
			const showTips = (value: boolean) => ({ settings: [settings[0], { ...settings[1], value }] });
			const { rerender } = open();

			await fireEvent.click(switchOf('Show tips'));
			await rerender(showTips(true));
			await fireEvent.click(switchOf('Show tips'));
			await rerender(showTips(false));
			failures[0](new Error('no IPC'));
			failures[1](new Error('no IPC'));
			await new Promise((resolve) => setTimeout(resolve, 0));

			expect(switchOf('Show tips')).not.toBeChecked();
			expect(saveFailureText()).not.toBe('');
		});

		it('takes the message away again after a save that works', async () => {
			onchange.mockRejectedValueOnce(new Error('no IPC'));
			vi.spyOn(console, 'warn').mockImplementation(() => {});
			open();
			await fireEvent.click(switchOf('Show tips'));
			await waitFor(() => expect(saveFailureText()).not.toBe(''));

			await fireEvent.click(switchOf('Show tips'));

			await waitFor(() => expect(saveFailureText()).toBe(''));
			expect(switchOf('Show tips')).toBeChecked();
		});
	});

	describe('the value of a window of its own', () => {
		it('shows no mark and no reset button for a setting that follows the default', () => {
			open();

			for (const label of ['Ask before removing', 'Show tips']) {
				expect(marksIn(rowOf(label))).toHaveLength(0);
				expect(resetIn(rowOf(label))).not.toBeInTheDocument();
			}
		});

		it('shows a mark and a reset button for a setting the window has its own value of, and for no other', () => {
			open({ settings: withOwn('showTips') });

			expect(marksIn(rowOf('Show tips'))).toHaveLength(1);
			expect(resetIn(rowOf('Show tips'))).toBeInTheDocument();
			expect(marksIn(rowOf('Ask before removing'))).toHaveLength(0);
			expect(resetIn(rowOf('Ask before removing'))).not.toBeInTheDocument();
		});

		it('names the setting on its reset button, so a list of them can be told apart', () => {
			open({ settings: withOwn('askBeforeRemoving', 'showTips') });

			expect(
				screen.getByRole('button', { name: 'Reset to default: Ask before removing' })
			).toBeInTheDocument();
			expect(
				screen.getByRole('button', { name: 'Reset to default: Show tips' })
			).toBeInTheDocument();
		});

		it('reports the setting when its reset button is clicked', async () => {
			open({ settings: withOwn('showTips') });

			await fireEvent.click(screen.getByRole('button', { name: 'Reset to default: Show tips' }));

			expect(onreset).toHaveBeenCalledExactlyOnceWith('showTips');
			expect(onchange).not.toHaveBeenCalled();
		});

		it('keeps the focus in the row after a reset, though the reset button goes', async () => {
			const { rerender } = open({ settings: withOwn('showTips') });
			const reset = screen.getByRole('button', { name: 'Reset to default: Show tips' });
			reset.focus();

			await fireEvent.click(reset);
			await rerender({ settings });

			expect(resetIn(rowOf('Show tips'))).not.toBeInTheDocument();
			expect(switchOf('Show tips')).toHaveFocus();
		});

		it('says the setting could not be saved when a reset fails', async () => {
			onreset.mockRejectedValue(new Error('no IPC'));
			vi.spyOn(console, 'warn').mockImplementation(() => {});
			open({ settings: withOwn('showTips') });

			await fireEvent.click(screen.getByRole('button', { name: 'Reset to default: Show tips' }));

			await waitFor(() =>
				expect(saveFailure()).toHaveTextContent("Couldn't save the setting. Try again.")
			);
		});
	});

	describe('making the values of this window the default', () => {
		it('has two buttons, and no apply buttons', () => {
			open();

			expect(screen.getByRole('button', { name: 'Make this the default' })).toBeInTheDocument();
			expect(screen.getByRole('button', { name: 'Use for all windows' })).toBeInTheDocument();
			expect(screen.queryByRole('button', { name: /apply/i })).not.toBeInTheDocument();
		});

		it('shows the two buttons also when the window has no value of its own, and with no other window', () => {
			open({ settings });

			expect(screen.getAllByRole('button', { name: /default|all windows/ })).toHaveLength(2);
		});

		it('makes the default with the first button, and does not use it for all windows', async () => {
			open({ settings: withOwn('showTips') });

			await fireEvent.click(screen.getByRole('button', { name: 'Make this the default' }));

			expect(onmakedefault).toHaveBeenCalledOnce();
			expect(onuseforall).not.toHaveBeenCalled();
		});

		it('uses the values for all windows with the second button', async () => {
			open({ settings: withOwn('showTips') });

			await fireEvent.click(screen.getByRole('button', { name: 'Use for all windows' }));

			expect(onuseforall).toHaveBeenCalledOnce();
			expect(onmakedefault).not.toHaveBeenCalled();
		});

		it.each(['Make this the default', 'Use for all windows'])(
			'says the setting could not be saved when %s fails, and leaves the switches alone',
			async (name) => {
				onmakedefault.mockRejectedValue(new Error('no IPC'));
				onuseforall.mockRejectedValue(new Error('no IPC'));
				vi.spyOn(console, 'warn').mockImplementation(() => {});
				open();

				await fireEvent.click(screen.getByRole('button', { name }));

				await waitFor(() =>
					expect(saveFailure()).toHaveTextContent("Couldn't save the setting. Try again.")
				);
				expect(switchOf('Ask before removing')).toBeChecked();
				expect(switchOf('Show tips')).not.toBeChecked();
			}
		);
	});

	describe('shared settings', () => {
		it('shows no mark, no reset button and neither of the two buttons when every setting is shared', () => {
			open({ settings: [sharedSetting] });

			expect(marksIn(rowOf('Snap windows'))).toHaveLength(0);
			expect(screen.queryByRole('button', { name: /^Reset to default/ })).not.toBeInTheDocument();
			expect(
				screen.queryByRole('button', { name: 'Make this the default' })
			).not.toBeInTheDocument();
			expect(screen.queryByRole('button', { name: 'Use for all windows' })).not.toBeInTheDocument();
		});

		it('keeps a shared setting out of the marks and the reset buttons next to settings of the window', () => {
			open({ settings: [sharedSetting, ...withOwn('showTips')] });

			expect(marksIn(rowOf('Snap windows'))).toHaveLength(0);
			expect(resetIn(rowOf('Snap windows'))).not.toBeInTheDocument();
			expect(resetIn(rowOf('Show tips'))).toBeInTheDocument();
			expect(screen.getByRole('button', { name: 'Make this the default' })).toBeInTheDocument();
		});

		it('saves a shared setting like any other', async () => {
			open({ settings: [sharedSetting] });

			await fireEvent.click(switchOf('Snap windows'));

			expect(onchange).toHaveBeenCalledExactlyOnceWith('ui.snapWindows', false);
		});
	});

	describe('keeping every control in its place', () => {
		const longLabel = 'Ask before removing an item from a folder when the folder is shared';

		/** What a row is made of, as the same elements, so a part that comes and goes has a place that stays. */
		const partsOf = (row: HTMLElement) => Array.from(row.children);

		it('has the place for the message from the start, as one element that only gets its text', async () => {
			onchange.mockRejectedValue(new Error('no IPC'));
			vi.spyOn(console, 'warn').mockImplementation(() => {});
			open();
			const place = saveFailure();
			const before = Array.from(place.parentElement?.children ?? []);

			await fireEvent.click(switchOf('Show tips'));
			await waitFor(() => expect((place.textContent ?? '').trim()).not.toBe(''));

			expect(saveFailure()).toBe(place);
			expect(Array.from(place.parentElement?.children ?? [])).toEqual(before);
		});

		it('has room for the message on two lines, so a longer text does not push the buttons', () => {
			open();

			expect(saveFailure()).toHaveClass('min-h-8');
		});

		it('keeps every part of a row as the same element, in the same order, when the mark and the reset button come and go', async () => {
			const { rerender } = open({ settings: [{ ...settings[0], label: longLabel }, settings[1]] });
			const row = rowOf(longLabel);
			const before = partsOf(row);
			const switchBefore = switchOf(longLabel);

			await rerender({ settings: [{ ...settings[0], label: longLabel, own: true }, settings[1]] });
			expect(marksIn(row)).toHaveLength(1);
			expect(partsOf(row)).toEqual(before);
			await rerender({ settings: [{ ...settings[0], label: longLabel }, settings[1]] });

			expect(marksIn(row)).toHaveLength(0);
			expect(partsOf(row)).toEqual(before);
			expect(switchOf(longLabel)).toBe(switchBefore);
		});

		it('gives the mark and the reset button a place of a fixed size that is there with and without them', async () => {
			const { rerender } = open();
			const [markPlace, , resetPlace] = partsOf(rowOf('Show tips'));

			expect(markPlace).toHaveClass('shrink-0', 'h-2', 'w-2');
			expect(resetPlace).toHaveClass('shrink-0', 'size-6');
			expect(markPlace).toBeEmptyDOMElement();
			expect(resetPlace).toBeEmptyDOMElement();
			await rerender({ settings: withOwn('showTips') });

			expect(partsOf(rowOf('Show tips'))[0]).toBe(markPlace);
			expect(partsOf(rowOf('Show tips'))[2]).toBe(resetPlace);
			expect(resetPlace).toContainElement(resetIn(rowOf('Show tips')));
		});

		it('lets a long label wrap in its own part, with the switch and the reset button on its first line', () => {
			open({ settings: [{ ...settings[0], label: longLabel, own: true }] });

			const row = rowOf(longLabel);
			expect(row).toHaveClass('items-start');
			const [markPlace, label, resetPlace] = partsOf(row);
			expect(label).toHaveClass('min-w-0', 'flex-1');
			expect(label.querySelector('span:last-child')).toHaveClass('wrap-anywhere');
			expect(markPlace).toHaveClass('shrink-0');
			expect(resetPlace).toHaveClass('shrink-0');
		});

		it('gives a shared setting the same parts when settings of the window sit next to it, so the switches line up', () => {
			open({ settings: [sharedSetting, ...settings] });

			const parts = (label: string) => partsOf(rowOf(label)).map((part) => part.tagName);
			expect(parts('Snap windows')).toEqual(parts('Show tips'));
		});

		it('shows a dialog of only shared settings as it was, without the places for a mark and a reset button', () => {
			open({ settings: [sharedSetting] });

			expect(partsOf(rowOf('Snap windows'))).toHaveLength(1);
		});

		it('lets the two buttons wrap in a small dialog, whatever the language says, and never grow or shrink with the values', async () => {
			const { rerender } = open();
			const buttons = screen.getByRole('button', { name: 'Make this the default' }).parentElement;

			expect(buttons).toHaveClass('flex-wrap');
			await rerender({ settings: withOwn('askBeforeRemoving', 'showTips') });

			expect(screen.getByRole('button', { name: 'Make this the default' }).parentElement).toBe(
				buttons
			);
			expect(screen.getByRole('button', { name: 'Make this the default' })).not.toBeDisabled();
			expect(screen.getByRole('button', { name: 'Use for all windows' })).not.toBeDisabled();
		});
	});
});
