import { fireEvent, render, screen } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ModuleInstance } from '../lib/bindings';
import { HostStore } from '../lib/store.svelte';
import type { PageSettings, WindowSaves } from '../windows/window-settings';
import MicrophoneSettingsPage from './MicrophoneSettingsPage.svelte';

vi.mock('../lib/bindings', () => ({ commands: {} }));

const saveSettings = vi.fn<WindowSaves['saveSettings']>();
const settings = { setUnsaved: vi.fn(), close: vi.fn() };

const openSettings = (chosen: object = {}) =>
	render(MicrophoneSettingsPage, {
		store: new HostStore(),
		moduleWindow: { id: 'mic-a', settingsJson: JSON.stringify(chosen) } as ModuleInstance,
		settings: settings as unknown as PageSettings,
		saves: { saveSettings } as unknown as WindowSaves,
		localOutputs: [{ id: 'output-a', title: 'Local Output: Speakers' }]
	});

const buffer = () => screen.getByLabelText(/^Buffer/);
const press = (name: string) => fireEvent.click(screen.getByRole('button', { name }));

describe('MicrophoneSettingsPage', () => {
	beforeEach(() => {
		saveSettings.mockReset().mockResolvedValue(undefined);
		settings.setUnsaved.mockReset();
		settings.close.mockReset();
	});

	it('saves what the user changed and then closes', async () => {
		openSettings({ gainDb: 6 });

		await fireEvent.change(buffer(), { target: { value: '64' } });
		expect(settings.setUnsaved).toHaveBeenLastCalledWith(true);
		await press('Save');

		await vi.waitFor(() => expect(settings.close).toHaveBeenCalledOnce());
		expect(saveSettings).toHaveBeenCalledExactlyOnceWith({ bufferFrames: 64 });
		expect(settings.setUnsaved).toHaveBeenLastCalledWith(false);
	});

	it('saves nothing when nothing changed', async () => {
		openSettings();

		await press('Save');

		await vi.waitFor(() => expect(settings.close).toHaveBeenCalledOnce());
		expect(saveSettings).not.toHaveBeenCalled();
	});

	it('stays open when it is not saved', async () => {
		saveSettings.mockRejectedValue(new Error('no disk'));
		openSettings();

		await fireEvent.change(buffer(), { target: { value: '64' } });
		await press('Save');

		await vi.waitFor(() =>
			expect(screen.getByRole('alert')).toHaveTextContent("Couldn't save the settings. Try again.")
		);
		expect(settings.close).not.toHaveBeenCalled();
	});

	it('closes without a save on Cancel', async () => {
		openSettings();

		await fireEvent.change(buffer(), { target: { value: '64' } });
		await press('Cancel');

		expect(settings.setUnsaved).toHaveBeenLastCalledWith(false);
		expect(settings.close).toHaveBeenCalledOnce();
		expect(saveSettings).not.toHaveBeenCalled();
	});

	it('has the Local Outputs by their titles', () => {
		openSettings({ monitorOutput: 'output-a' });

		const list = screen.getByLabelText<HTMLSelectElement>('Hear yourself in');
		expect(list.selectedOptions[0]).toHaveTextContent('Local Output: Speakers');
	});
});
