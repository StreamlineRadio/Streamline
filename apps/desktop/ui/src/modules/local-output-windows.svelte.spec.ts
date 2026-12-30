import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { StoreMessage } from '../lib/bindings';
import { HostStore } from '../lib/store.svelte';
import { LocalOutputWindows } from './local-output-windows.svelte';

const { commands, channels } = vi.hoisted(() => ({
	commands: {
		storeSubscribe: vi.fn(),
		storeAck: vi.fn(),
		outputSelect: vi.fn()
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

function hostSends(messages: StoreMessage[]) {
	channels.at(-1)?.onmessage({ messages, live: [] });
}

async function connectedStore(
	entries: { instance: string; interface: string; state: Record<string, unknown> }[] = [
		{ instance: 'local-output', interface: OUTPUT, state: playing },
		{ instance: 'audio-devices', interface: DEVICES, state: { outputs: devices, inputs: [] } }
	]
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

describe('LocalOutputWindows', () => {
	let windows: LocalOutputWindows | undefined;

	const made = (store: HostStore) => (windows = new LocalOutputWindows(store));

	beforeEach(() => {
		channels.length = 0;
		for (const command of Object.values(commands)) {
			command.mockReset();
			command.mockResolvedValue(null);
		}
	});

	afterEach(() => windows?.destroy());

	it('shows the output and the devices of the host', async () => {
		const shared = made(await connectedStore());

		expect(shared.output?.deviceId).toBe('pipewire:speakers');
		expect(shared.devices).toEqual(devices);
	});

	it('has no output and no devices until the host has published them', async () => {
		const shared = made(await connectedStore([]));

		expect(shared.output).toBeUndefined();
		expect(shared.devices).toEqual([]);
	});

	it('follows the devices that come and go', async () => {
		const shared = made(await connectedStore());
		const usb = { id: 'pipewire:usb', name: 'USB', isDefault: false };

		devicesChange([...devices, usb]);
		expect(shared.devices).toEqual([...devices, usb]);

		devicesChange([devices[0]]);
		expect(shared.devices).toEqual([devices[0]]);
	});

	it('picks a device through the host', async () => {
		const shared = made(await connectedStore());

		await shared.pick('pipewire:headphones');

		expect(commands.outputSelect).toHaveBeenCalledExactlyOnceWith('pipewire:headphones');
		expect(shared.pickFailure).toBeNull();
	});

	it('keeps why a pick failed, and passes the refusal on', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		commands.outputSelect.mockRejectedValue({ kind: 'notFound' });
		const shared = made(await connectedStore());

		await expect(shared.pick('pipewire:headphones')).rejects.toEqual({ kind: 'notFound' });

		expect(shared.pickFailure).toBe('notFound');
		warn.mockRestore();
	});

	it('clears a failed pick at the next pick', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		commands.outputSelect.mockRejectedValueOnce({ kind: 'notFound' });
		const shared = made(await connectedStore());
		await shared.pick('pipewire:headphones').catch(() => {});

		await shared.pick('pipewire:speakers');

		expect(shared.pickFailure).toBeNull();
		warn.mockRestore();
	});

	it('clears a failed pick when the output changes, and keeps it for a new volume or device', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		commands.outputSelect.mockRejectedValueOnce({ kind: 'unsupported' });
		const shared = made(await connectedStore());
		await shared.pick('pipewire:headphones').catch(() => {});

		outputChanges({ volume: 0.5 });
		devicesChange([devices[0]]);
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(shared.pickFailure).toBe('unsupported');
		outputChanges({ status: 'missing' });

		await vi.waitFor(() => expect(shared.pickFailure).toBeNull());
		warn.mockRestore();
	});
});
