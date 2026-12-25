import { fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { StoreMessage } from '../lib/bindings';
import { HostStore } from '../lib/store.svelte';
import LocalOutputWindow from './LocalOutputWindow.svelte';
import { LocalOutputWindows } from './local-output-windows.svelte';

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
	channels.at(-1)?.onmessage({ messages, live: [] });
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

const shared: LocalOutputWindows[] = [];

/** How often the host was asked for the devices once the windows that opened have asked. */
async function listingsOnceOpen() {
	await vi.waitFor(() => expect(commands.outputDevices).toHaveBeenCalled());
	await new Promise((resolve) => setTimeout(resolve, 0));
	return commands.outputDevices.mock.calls.length;
}

/** One window on its own copy of what the windows share, as the app has one per module. */
function renderWindow(store: HostStore) {
	const windows = new LocalOutputWindows(store);
	shared.push(windows);
	return render(LocalOutputWindow, { windows });
}

describe('LocalOutputWindow', () => {
	afterEach(() => {
		for (const windows of shared.splice(0)) windows.destroy();
	});

	beforeEach(() => {
		channels.length = 0;
		for (const command of Object.values(commands)) {
			command.mockReset();
			command.mockResolvedValue(null);
		}
		commands.outputDevices.mockResolvedValue(devices);
	});

	it('lists the devices of the host and shows the one that plays', async () => {
		renderWindow(await connectedStore());

		await vi.waitFor(() => expect(select().options).toHaveLength(2));
		expect(select().value).toBe('pipewire:speakers');
	});

	it('picks a device through the host', async () => {
		renderWindow(await connectedStore());
		await vi.waitFor(() => expect(select().options).toHaveLength(2));

		await fireEvent.change(select(), { target: { value: 'pipewire:headphones' } });

		expect(commands.outputSelect).toHaveBeenCalledExactlyOnceWith('pipewire:headphones');
	});

	it('shows why a pick failed until the output changes', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		commands.outputSelect.mockRejectedValue({ kind: 'notFound' });
		renderWindow(await connectedStore());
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
		renderWindow(await connectedStore());
		const opened = await listingsOnceOpen();

		outputChanges({ deviceId: 'pipewire:headphones', deviceName: 'Headphones' });
		await vi.waitFor(() => expect(commands.outputDevices).toHaveBeenCalledTimes(opened + 1));
		await fireEvent.focus(select());

		expect(commands.outputDevices).toHaveBeenCalledTimes(opened + 2);
	});

	it('keeps the device list and the failure when only the volume changes', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		commands.outputSelect.mockRejectedValue({ kind: 'unsupported' });
		renderWindow(await connectedStore());
		await vi.waitFor(() => expect(select().options).toHaveLength(2));
		const opened = await listingsOnceOpen();
		await fireEvent.change(select(), { target: { value: 'pipewire:headphones' } });
		await vi.waitFor(() => expect(status()).toHaveTextContent("can't play 48 kHz stereo"));

		outputChanges({ volume: 0.5 });
		await vi.waitFor(() =>
			expect(screen.getByTestId('local-output-volume')).toHaveTextContent('-6.0 dB')
		);

		expect(commands.outputDevices).toHaveBeenCalledTimes(opened);
		expect(status()).toHaveTextContent("can't play 48 kHz stereo");
		warn.mockRestore();
	});

	it('sets the volume through the host', async () => {
		renderWindow(await connectedStore());

		await fireEvent.input(screen.getByRole('slider', { name: 'Volume' }), {
			target: { value: '0.25' }
		});

		expect(commands.outputSetVolume).toHaveBeenCalledExactlyOnceWith(0.25);
	});

	it('says there is no engine when the host published no output, and asks for no devices', async () => {
		renderWindow(await connectedStore([]));

		expect(status()).toHaveTextContent('No audio engine, so nothing plays here.');
		expect(commands.outputDevices).not.toHaveBeenCalled();
	});
});

describe('two Local Output windows', () => {
	const selects = () =>
		screen.getAllByRole('combobox', { name: 'Output device' }) as HTMLSelectElement[];
	const statuses = () => screen.getAllByTestId('local-output-status');

	afterEach(() => {
		for (const windows of shared.splice(0)) windows.destroy();
	});

	beforeEach(() => {
		channels.length = 0;
		for (const command of Object.values(commands)) {
			command.mockReset();
			command.mockResolvedValue(null);
		}
		commands.outputDevices.mockResolvedValue(devices);
	});

	/** Two windows on the same shared object, as the app gives every Local Output window. */
	async function renderTwo() {
		const store = await connectedStore();
		const windows = new LocalOutputWindows(store);
		shared.push(windows);
		render(LocalOutputWindow, { windows });
		render(LocalOutputWindow, { windows });
		await vi.waitFor(() => expect(selects().map((list) => list.options.length)).toEqual([2, 2]));
	}

	it('lists the same devices in both', async () => {
		await renderTwo();

		expect(selects().map((list) => list.value)).toEqual(['pipewire:speakers', 'pipewire:speakers']);
	});

	it('lists the devices again when a window opens, into the list the open windows show', async () => {
		const windows = new LocalOutputWindows(await connectedStore());
		shared.push(windows);
		render(LocalOutputWindow, { windows });
		await vi.waitFor(() => expect(selects()[0].options).toHaveLength(2));
		commands.outputDevices.mockResolvedValue([
			...devices,
			{ id: 'pipewire:usb', name: 'USB', isDefault: false }
		]);

		render(LocalOutputWindow, { windows });

		await vi.waitFor(() => expect(selects().map((list) => list.options.length)).toEqual([3, 3]));
	});

	it('lists the devices once for a device change, and shows the new device in both', async () => {
		await renderTwo();
		const opened = await listingsOnceOpen();

		outputChanges({ deviceId: 'pipewire:headphones', deviceName: 'Headphones' });
		await vi.waitFor(() =>
			expect(selects().map((list) => list.value)).toEqual([
				'pipewire:headphones',
				'pipewire:headphones'
			])
		);
		await new Promise((resolve) => setTimeout(resolve, 0));

		expect(commands.outputDevices).toHaveBeenCalledTimes(opened + 1);
	});

	it('shows in both why a pick failed in one, and clears it at the next pick in the other', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		commands.outputSelect.mockRejectedValueOnce({ kind: 'notFound' });
		await renderTwo();

		await fireEvent.change(selects()[0], { target: { value: 'pipewire:headphones' } });
		await vi.waitFor(() =>
			expect(statuses().map((line) => line.textContent)).toEqual([
				"That device isn't there any more.",
				"That device isn't there any more."
			])
		);
		await fireEvent.change(selects()[1], { target: { value: 'pipewire:headphones' } });

		await vi.waitFor(() => expect(statuses().map((line) => line.textContent)).toEqual(['', '']));
		expect(commands.outputSelect).toHaveBeenCalledTimes(2);
		warn.mockRestore();
	});

	it('shows a new volume in both', async () => {
		await renderTwo();

		outputChanges({ volume: 0.5 });

		await vi.waitFor(() =>
			expect(
				screen.getAllByTestId('local-output-volume').map((label) => label.textContent)
			).toEqual(['-6.0 dB', '-6.0 dB'])
		);
	});
});
