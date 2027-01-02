import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { StoreMessage } from '../lib/bindings';
import { HostStore } from '../lib/store.svelte';
import LocalOutputWindow from './LocalOutputWindow.svelte';

const { commands, channels } = vi.hoisted(() => ({
	commands: {
		storeSubscribe: vi.fn(),
		storeAck: vi.fn(),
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
const DEVICES = 'streamline:audio-devices@1';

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
	entries: Entry[] = [
		{ instance: 'output-a', interface: OUTPUT, state: playing },
		{ instance: 'audio-devices', interface: DEVICES, state: { outputs: devices, inputs: [] } }
	]
) {
	const store = new HostStore();
	await store.connect();
	seq = 0;
	hostSends([sequenced({ kind: 'snapshot', entries })]);
	return store;
}

function outputChanges(changes: Record<string, unknown>, instance = 'output-a') {
	hostSends([sequenced({ kind: 'patch', instance, interface: OUTPUT, changes })]);
}

function devicesChange(outputs: typeof devices) {
	hostSends([
		sequenced({
			kind: 'patch',
			instance: 'audio-devices',
			interface: DEVICES,
			changes: { outputs, inputs: [] }
		})
	]);
}

const select = () => screen.getByRole('combobox', { name: 'Output device' }) as HTMLSelectElement;
const status = () => screen.getByTestId('local-output-status');

const renderWindow = (store: HostStore, windowId = 'output-a') =>
	render(LocalOutputWindow, { windowId, store });

describe('LocalOutputWindow', () => {
	beforeEach(() => {
		channels.length = 0;
		for (const command of Object.values(commands)) {
			command.mockReset();
			command.mockResolvedValue(null);
		}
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

		expect(commands.outputSelect).toHaveBeenCalledExactlyOnceWith(
			'output-a',
			'pipewire:headphones'
		);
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

	it('keeps the failure when only the volume or the list of devices changes', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		commands.outputSelect.mockRejectedValue({ kind: 'unsupported' });
		renderWindow(await connectedStore());
		await vi.waitFor(() => expect(select().options).toHaveLength(2));
		await fireEvent.change(select(), { target: { value: 'pipewire:headphones' } });
		await vi.waitFor(() => expect(status()).toHaveTextContent("can't play 48 kHz stereo"));

		outputChanges({ volume: 0.5 });
		devicesChange([...devices, { id: 'pipewire:usb', name: 'USB', isDefault: false }]);
		await vi.waitFor(() => expect(select().options).toHaveLength(3));

		expect(screen.getByTestId('local-output-volume')).toHaveTextContent('-6.0 dB');
		expect(status()).toHaveTextContent("can't play 48 kHz stereo");
		warn.mockRestore();
	});

	it('sets the volume through the host', async () => {
		renderWindow(await connectedStore());

		await fireEvent.input(screen.getByRole('slider', { name: 'Volume' }), {
			target: { value: '0.25' }
		});

		expect(commands.outputSetVolume).toHaveBeenCalledExactlyOnceWith('output-a', 0.25);
	});

	it('says there is no engine when the host published none', async () => {
		renderWindow(await connectedStore([]));

		expect(status()).toHaveTextContent('No audio engine, so nothing plays here.');
	});

	it('says nothing until the host has published the output', async () => {
		const engine = { instance: 'audio-clock', interface: 'streamline:audio-clock@1', state: {} };
		renderWindow(await connectedStore([engine]));

		expect(status().textContent!.trim()).toBe('');
	});

	it('keeps showing its device when the output goes, as the window is there a little longer', async () => {
		renderWindow(await connectedStore());
		await vi.waitFor(() => expect(select().options).toHaveLength(2));
		outputChanges({ status: 'missing', volume: 0.5 });
		const missing = 'Device missing. The stream keeps going.';
		await vi.waitFor(() => expect(status()).toHaveTextContent(missing));

		hostSends([sequenced({ kind: 'removed', instance: 'output-a', interface: OUTPUT })]);
		await tick();

		expect(select().selectedOptions[0]).toHaveTextContent('Speakers (missing)');
		expect(status()).toHaveTextContent(missing);
		expect(screen.getByTestId('local-output-volume')).toHaveTextContent('-6.0 dB');
	});
});

describe('two Local Output windows', () => {
	const selects = () =>
		screen.getAllByRole('combobox', { name: 'Output device' }) as HTMLSelectElement[];
	const statuses = () => screen.getAllByTestId('local-output-status');

	beforeEach(() => {
		channels.length = 0;
		for (const command of Object.values(commands)) {
			command.mockReset();
			command.mockResolvedValue(null);
		}
	});

	/** The second one has no device yet, as after it was added. */
	async function renderTwo() {
		const unpicked = { deviceId: null, deviceName: null, status: 'none', volume: 1 };
		const store = await connectedStore([
			{ instance: 'output-a', interface: OUTPUT, state: playing },
			{ instance: 'output-b', interface: OUTPUT, state: unpicked },
			{ instance: 'audio-devices', interface: DEVICES, state: { outputs: devices, inputs: [] } }
		]);
		renderWindow(store, 'output-a');
		renderWindow(store, 'output-b');
		await vi.waitFor(() => expect(selects().map((list) => list.options.length)).toEqual([2, 3]));
	}

	it('show the device and the volume of their own, and the same devices to pick from', async () => {
		await renderTwo();
		expect(selects().map((list) => list.value)).toEqual(['pipewire:speakers', '']);
		expect(statuses().map((line) => line.textContent)).toEqual([
			'',
			'Pick a device to play on. The stream keeps going.'
		]);

		outputChanges(
			{ deviceId: 'pipewire:headphones', deviceName: 'Headphones', status: 'open', volume: 0.5 },
			'output-b'
		);

		await vi.waitFor(() =>
			expect(selects().map((list) => list.value)).toEqual([
				'pipewire:speakers',
				'pipewire:headphones'
			])
		);
		expect(screen.getAllByTestId('local-output-volume').map((label) => label.textContent)).toEqual([
			'0.0 dB',
			'-6.0 dB'
		]);
		devicesChange([{ id: 'pipewire:usb', name: 'USB', isDefault: false }, ...devices]);
		await vi.waitFor(() => expect(selects().map((list) => list.options.length)).toEqual([3, 3]));
	});

	it('pick a device each, and a pick that fails says so only in its own window', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		commands.outputSelect.mockRejectedValueOnce({ kind: 'tooManyDevices' });
		await renderTwo();

		await fireEvent.change(selects()[1], { target: { value: 'pipewire:headphones' } });

		expect(commands.outputSelect).toHaveBeenCalledExactlyOnceWith(
			'output-b',
			'pipewire:headphones'
		);
		await vi.waitFor(() =>
			expect(statuses().map((line) => line.textContent)).toEqual([
				'',
				'Streamline plays on 8 devices at most.'
			])
		);
		warn.mockRestore();
	});
});
