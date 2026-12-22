import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import WindowSettings from './WindowSettings.svelte';
import type { WindowSetting } from './window-settings';

const settings: WindowSetting[] = [
	{ key: 'askBeforeRemoving', label: 'Ask before removing', value: true },
	{ key: 'showTips', label: 'Show tips', value: false }
];

const onchange = vi.fn<(key: string, value: boolean) => Promise<void>>();
const onapply = vi.fn<(keys: string[]) => Promise<void>>();
const onclose = vi.fn();

function open(overrides: Partial<Parameters<typeof WindowSettings>[1]> = {}) {
	return render(WindowSettings, {
		windowTitle: 'Library: A',
		settings,
		canApply: false,
		onchange,
		onapply,
		onclose,
		...overrides
	});
}

const switchOf = (label: string | RegExp) => screen.getByRole('switch', { name: label });
const saveFailure = () => screen.getByRole('alert');
const saveFailureText = () => (saveFailure().textContent ?? '').trim();

describe('WindowSettings', () => {
	beforeEach(() => {
		onchange.mockReset();
		onchange.mockResolvedValue(undefined);
		onapply.mockReset();
		onapply.mockResolvedValue(undefined);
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

	describe('applying to the other windows', () => {
		it('shows no apply buttons when there is no other window of the type', () => {
			open({ canApply: false });

			expect(screen.queryByRole('button', { name: /apply/i })).not.toBeInTheDocument();
		});

		it('shows an apply button for each setting and one for all of them', () => {
			open({ canApply: true });

			expect(
				screen.getAllByRole('button', { name: 'Apply to all windows of this type' })
			).toHaveLength(2);
			expect(
				screen.getByRole('button', { name: 'Apply all settings to all windows of this type' })
			).toBeInTheDocument();
		});

		it('tells which setting each apply button is for', () => {
			open({ canApply: true });

			const [first, second] = screen.getAllByRole('button', {
				name: 'Apply to all windows of this type'
			});
			expect(first).toHaveAccessibleDescription('Ask before removing');
			expect(second).toHaveAccessibleDescription('Show tips');
		});

		it('applies one setting with its button', async () => {
			open({ canApply: true });
			const [, second] = screen.getAllByRole('button', {
				name: 'Apply to all windows of this type'
			});

			await fireEvent.click(second);

			expect(onapply).toHaveBeenCalledExactlyOnceWith(['showTips']);
		});

		it('applies every setting with the button of the dialog', async () => {
			open({ canApply: true });

			await fireEvent.click(
				screen.getByRole('button', { name: 'Apply all settings to all windows of this type' })
			);

			expect(onapply).toHaveBeenCalledExactlyOnceWith(['askBeforeRemoving', 'showTips']);
		});

		it('says the setting could not be saved when applying fails, and leaves the switches alone', async () => {
			onapply.mockRejectedValue(new Error('no IPC'));
			vi.spyOn(console, 'warn').mockImplementation(() => {});
			open({ canApply: true });

			await fireEvent.click(
				screen.getByRole('button', { name: 'Apply all settings to all windows of this type' })
			);

			await waitFor(() =>
				expect(saveFailure()).toHaveTextContent("Couldn't save the setting. Try again.")
			);
			expect(switchOf('Ask before removing')).toBeChecked();
			expect(switchOf('Show tips')).not.toBeChecked();
		});
	});

	describe('keeping every control in its place', () => {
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

		it('keeps the switch and the apply button on the first line of a long label', () => {
			open({
				canApply: true,
				settings: [
					{
						key: 'long',
						label: 'Ask before removing an item from a folder when the folder is shared',
						value: true
					}
				]
			});

			const row = switchOf(/Ask before removing an item/).closest('li');
			expect(row).toHaveClass('items-start');
			expect(row?.querySelector('button')).toHaveClass('shrink-0');
		});
	});
});
