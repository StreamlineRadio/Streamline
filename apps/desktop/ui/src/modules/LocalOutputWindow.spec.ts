import { fireEvent, render, screen } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { StoreMessage } from '../lib/bindings';
import { HostStore } from '../lib/store.svelte';
import LocalOutputWindow from './LocalOutputWindow.svelte';

const { commands, channels } = vi.hoisted(() => ({
	commands: {
		storeSubscribe: vi.fn(),
		storeAck: vi.fn(),
		outputDevices: vi.fn(),
		outputSelect: vi.fn(),
		outputSetVolume: vi.fn()
	},
	channels: [] as Array<{ onmessage: (payload: unknown) => void }>
}));

vi.mock('../lib/bindings', () => ({ commands }));
vi.mock('@tauri-apps/api/core', () => ({
	Channel: class {
		onmessage: (payload: unknown) => void = () => {};
		constructor() {
			channels.push(this);
		}
	}
}));

const OUTPUT = 'streamline:local-output@1';

const devices = [
	{ id: 'pipewire:speakers', name: 'Speakers', isDefault: true },
	{ id: 'pipewire:headphones', name: 'Headphones', isDefault: false }
];

const playing = {
	deviceId: 'pipewire:speakers',
	deviceName: 'Speakers',
	status: 'open',
	volume: 1
};

let seq = 0;
const sequenced = (message: Record<string, unknown>) =>
	({ epoch: 1, seq: ++seq, ...message }) as StoreMessage;

type Entry = { instance: string; interface: string; state: Record<string, unknown> };

function hostSends(messages: StoreMessage[]) {
	channels.at(-2)?.onmessage(messages);
}

async function connectedStore(
	entries: Entry[] = [{ instance: 'local-output', interface: OUTPUT, state: playing }]
) {
	const store = new HostStore();
	await store.connect();
	seq = 0;
	hostSends([sequenced({ kind: 'snapshot', entries })]);
	return store;
}

function outputChanges(changes: Record<string, unknown>) {
	hostSends([sequenced({ kind: 'patch', instance: 'local-output', interface: OUTPUT, changes })]);
}

const select = () => screen.getByRole('combobox', { name: 'Output device' }) as HTMLSelectElement;
const status = () => screen.getByTestId('local-output-status');

describe('LocalOutputWindow', () => {
	beforeEach(() => {
		channels.length = 0;
		for (const command of Object.values(commands)) {
			command.mockReset();
			command.mockResolvedValue(null);
		}
		commands.outputDevices.mockResolvedValue(devices);
	});

	it('lists the devices of the host and shows the one that plays', async () => {
		render(LocalOutputWindow, { store: await connectedStore() });

		await vi.waitFor(() => expect(select().options).toHaveLength(2));
		expect(select().value).toBe('pipewire:speakers');
	});

	it('picks a device through the host', async () => {
		render(LocalOutputWindow, { store: await connectedStore() });
		await vi.waitFor(() => expect(select().options).toHaveLength(2));

		await fireEvent.change(select(), { target: { value: 'pipewire:headphones' } });

		expect(commands.outputSelect).toHaveBeenCalledExactlyOnceWith('pipewire:headphones');
	});

	it('shows why a pick failed until the output changes', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		commands.outputSelect.mockRejectedValue({ kind: 'notFound' });
		render(LocalOutputWindow, { store: await connectedStore() });
		await vi.waitFor(() => expect(select().options).toHaveLength(2));

		await fireEvent.change(select(), { target: { value: 'pipewire:headphones' } });
		await vi.waitFor(() => expect(status()).toHaveTextContent("That device isn't there any more."));
		expect(select().value).toBe('pipewire:speakers');
		outputChanges({ status: 'missing' });

		await vi.waitFor(() =>
			expect(status()).toHaveTextContent('Device missing. The stream keeps going.')
		);
		warn.mockRestore();
	});

	it('asks for the devices again when the output changes and when the list gets the focus', async () => {
		render(LocalOutputWindow, { store: await connectedStore() });
		await vi.waitFor(() => expect(commands.outputDevices).toHaveBeenCalledOnce());

		outputChanges({ deviceId: 'pipewire:headphones', deviceName: 'Headphones' });
		await vi.waitFor(() => expect(commands.outputDevices).toHaveBeenCalledTimes(2));
		await fireEvent.focus(select());

		expect(commands.outputDevices).toHaveBeenCalledTimes(3);
	});

	it('keeps the device list and the failure when only the volume changes', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		commands.outputSelect.mockRejectedValue({ kind: 'unsupported' });
		render(LocalOutputWindow, { store: await connectedStore() });
		await vi.waitFor(() => expect(select().options).toHaveLength(2));
		await fireEvent.change(select(), { target: { value: 'pipewire:headphones' } });
		await vi.waitFor(() => expect(status()).toHaveTextContent("can't play 48 kHz stereo"));

		outputChanges({ volume: 0.5 });
		await vi.waitFor(() =>
			expect(screen.getByTestId('local-output-volume')).toHaveTextContent('-6.0 dB')
		);

		expect(commands.outputDevices).toHaveBeenCalledOnce();
		expect(status()).toHaveTextContent("can't play 48 kHz stereo");
		warn.mockRestore();
	});

	it('sets the volume through the host', async () => {
		render(LocalOutputWindow, { store: await connectedStore() });

		await fireEvent.input(screen.getByRole('slider', { name: 'Volume' }), {
			target: { value: '0.25' }
		});

		expect(commands.outputSetVolume).toHaveBeenCalledExactlyOnceWith(0.25);
	});

	it('says there is no engine when the host published no output, and asks for no devices', async () => {
		render(LocalOutputWindow, { store: await connectedStore([]) });

		expect(status()).toHaveTextContent('No audio engine, so nothing plays here.');
		expect(commands.outputDevices).not.toHaveBeenCalled();
	});
});
