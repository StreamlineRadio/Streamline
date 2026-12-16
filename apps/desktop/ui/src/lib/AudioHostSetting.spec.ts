import { fireEvent, render, screen } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import AudioHostSetting from './AudioHostSetting.svelte';

const { audioHosts, settingsSet } = vi.hoisted(() => ({
	audioHosts: vi.fn(),
	settingsSet: vi.fn()
}));

vi.mock('./bindings', () => ({ commands: { audioHosts, settingsSet } }));

describe('AudioHostSetting', () => {
	beforeEach(() => {
		audioHosts.mockReset();
		audioHosts.mockResolvedValue(['auto', 'pipewire', 'pulseaudio', 'alsa']);
		settingsSet.mockReset();
		settingsSet.mockResolvedValue(null);
	});

	it('offers Auto and the three Linux hosts, with the stored one selected', async () => {
		render(AudioHostSetting, { current: 'pulseaudio' });

		const select = await screen.findByRole('combobox', { name: 'Audio host' });
		const options = screen.getAllByRole('option').map((option) => option.textContent);
		expect(options).toEqual(['Auto', 'PipeWire', 'PulseAudio', 'ALSA']);
		expect(select).toHaveValue('pulseaudio');
	});

	it('says what Auto does', async () => {
		render(AudioHostSetting, { current: 'auto' });

		expect(
			await screen.findByText('Auto uses PipeWire, then PulseAudio, then ALSA.')
		).toBeInTheDocument();
	});

	it('stores the host the user picks', async () => {
		render(AudioHostSetting, { current: 'auto' });
		const select = await screen.findByRole('combobox', { name: 'Audio host' });

		await fireEvent.change(select, { target: { value: 'alsa' } });

		expect(settingsSet).toHaveBeenCalledExactlyOnceWith('audio.host', 'alsa');
	});

	it('follows the stored host when it changes', async () => {
		const { rerender } = render(AudioHostSetting, { current: 'auto' });
		const select = await screen.findByRole('combobox', { name: 'Audio host' });

		await rerender({ current: 'pipewire' });

		expect(select).toHaveValue('pipewire');
	});

	it('shows nothing where there is only one host to pick', async () => {
		audioHosts.mockResolvedValue(['auto']);

		render(AudioHostSetting, { current: 'auto' });
		await vi.waitFor(() => expect(audioHosts).toHaveBeenCalled());
		await new Promise((resolve) => setTimeout(resolve, 0));

		expect(screen.queryByRole('combobox')).not.toBeInTheDocument();
	});

	it('shows nothing when Rust does not answer', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		audioHosts.mockRejectedValue(new Error('no IPC'));

		render(AudioHostSetting, { current: 'auto' });
		await vi.waitFor(() => expect(warn).toHaveBeenCalled());

		expect(screen.queryByRole('combobox')).not.toBeInTheDocument();
		warn.mockRestore();
	});
});
