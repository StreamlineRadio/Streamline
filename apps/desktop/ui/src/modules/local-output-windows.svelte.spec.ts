import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { StoreMessage } from '../lib/bindings';
import { HostStore } from '../lib/store.svelte';
import { LocalOutputWindows } from './local-output-windows.svelte';

const { commands, channels } = vi.hoisted(() => ({
	commands: {
		storeSubscribe: vi.fn(),
		storeAck: vi.fn(),
		outputDevices: vi.fn(),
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
		{ instance: 'local-output', interface: OUTPUT, state: playing }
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

function deferred<Value>() {
	let resolve!: (value: Value) => void;
	const promise = new Promise<Value>((done) => (resolve = done));
	return { promise, resolve };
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
		commands.outputDevices.mockResolvedValue(devices);
	});

	afterEach(() => windows?.destroy());

	it('shows the output of the host, and lists the devices once it has one', async () => {
		const shared = made(await connectedStore());

		await vi.waitFor(() => expect(shared.devices).toEqual(devices));
		expect(shared.output?.deviceId).toBe('pipewire:speakers');
		expect(commands.outputDevices).toHaveBeenCalledOnce();
	});

	it('lists no devices while the host has no output', async () => {
		const shared = made(await connectedStore([]));
		await new Promise((resolve) => setTimeout(resolve, 0));

		shared.refresh();

		expect(shared.output).toBeUndefined();
		expect(commands.outputDevices).not.toHaveBeenCalled();
	});

	it('lists the devices once for a device change', async () => {
		made(await connectedStore());
		await vi.waitFor(() => expect(commands.outputDevices).toHaveBeenCalledOnce());

		outputChanges({ deviceId: 'pipewire:headphones', deviceName: 'Headphones' });
		await vi.waitFor(() => expect(commands.outputDevices).toHaveBeenCalledTimes(2));
		await new Promise((resolve) => setTimeout(resolve, 0));

		expect(commands.outputDevices).toHaveBeenCalledTimes(2);
	});

	it('lists them once for a change of the status too, and not for a new volume', async () => {
		made(await connectedStore());
		await vi.waitFor(() => expect(commands.outputDevices).toHaveBeenCalledOnce());

		outputChanges({ volume: 0.5 });
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(commands.outputDevices).toHaveBeenCalledOnce();
		outputChanges({ status: 'missing' });

		await vi.waitFor(() => expect(commands.outputDevices).toHaveBeenCalledTimes(2));
	});

	it('lists the devices again when asked to', async () => {
		const shared = made(await connectedStore());
		await vi.waitFor(() => expect(commands.outputDevices).toHaveBeenCalledOnce());

		shared.refresh();

		expect(commands.outputDevices).toHaveBeenCalledTimes(2);
	});

	it('keeps the list when the host cannot list the devices, and says so in the console', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		const shared = made(await connectedStore());
		await vi.waitFor(() => expect(shared.devices).toEqual(devices));
		commands.outputDevices.mockRejectedValueOnce(new Error('no host'));

		shared.refresh();
		await vi.waitFor(() => expect(warn).toHaveBeenCalledOnce());

		expect(shared.devices).toEqual(devices);
		warn.mockRestore();
	});

	it('does not let an older list of devices replace a newer one', async () => {
		const shared = made(await connectedStore());
		await vi.waitFor(() => expect(shared.devices).toEqual(devices));
		const older = deferred<typeof devices>();
		const newer = deferred<typeof devices>();
		commands.outputDevices.mockReturnValueOnce(older.promise).mockReturnValueOnce(newer.promise);

		shared.refresh();
		shared.refresh();
		newer.resolve([devices[1]]);
		await vi.waitFor(() => expect(shared.devices).toEqual([devices[1]]));
		older.resolve(devices);
		await new Promise((resolve) => setTimeout(resolve, 0));

		expect(shared.devices).toEqual([devices[1]]);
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

	it('clears a failed pick when the device changes, and keeps it for a new volume', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		commands.outputSelect.mockRejectedValueOnce({ kind: 'unsupported' });
		const shared = made(await connectedStore());
		await vi.waitFor(() => expect(commands.outputDevices).toHaveBeenCalledOnce());
		await shared.pick('pipewire:headphones').catch(() => {});

		outputChanges({ volume: 0.5 });
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(shared.pickFailure).toBe('unsupported');
		outputChanges({ status: 'missing' });

		await vi.waitFor(() => expect(shared.pickFailure).toBeNull());
		warn.mockRestore();
	});
});
