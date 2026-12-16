import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { LiveValue, StoreMessage } from './bindings';
import { HostStore } from './store.svelte';

const { storeSubscribe, storeAck, channels } = vi.hoisted(() => ({
	storeSubscribe: vi.fn(),
	storeAck: vi.fn(),
	channels: [] as Array<{ onmessage: (payload: unknown) => void }>
}));

vi.mock('./bindings', () => ({ commands: { storeSubscribe, storeAck } }));
vi.mock('@tauri-apps/api/core', () => ({
	Channel: class {
		onmessage: (payload: unknown) => void = () => {};
		constructor() {
			channels.push(this);
		}
	}
}));

const DIALOGS = 'streamline:dialogs@1';

const snapshot = (seq: number, open: unknown[] = []): StoreMessage => ({
	kind: 'snapshot',
	epoch: 1,
	seq,
	entries: [{ instance: 'host', interface: DIALOGS, state: { open } }]
});

const patch = (seq: number, open: unknown[]): StoreMessage => ({
	kind: 'patch',
	epoch: 1,
	seq,
	instance: 'host',
	interface: DIALOGS,
	changes: { open }
});

const lastSubscription = () => {
	const [onMessage, onLive] = storeSubscribe.mock.calls.at(-1) as [
		{ onmessage: (messages: StoreMessage[]) => void },
		{ onmessage: (values: LiveValue[]) => void }
	];
	return { onMessage, onLive };
};

describe('HostStore', () => {
	beforeEach(() => {
		channels.length = 0;
		storeSubscribe.mockReset();
		storeSubscribe.mockResolvedValue(undefined);
		storeAck.mockReset();
		storeAck.mockResolvedValue(undefined);
	});

	it('knows nothing until the host has sent its snapshot', async () => {
		const store = new HostStore();
		await store.connect();

		expect(store.state('host', DIALOGS)).toBeUndefined();
	});

	it('holds the state of the snapshot and the patches that follow, and acknowledges each batch', async () => {
		const store = new HostStore();
		await store.connect();
		const { onMessage } = lastSubscription();

		onMessage.onmessage([snapshot(1), patch(2, [{ id: 0 }])]);

		expect(store.state('host', DIALOGS)).toEqual({ open: [{ id: 0 }] });
		expect(storeAck).toHaveBeenCalledExactlyOnceWith('messages');
	});

	it('subscribes again instead of acknowledging when a batch leaves a gap', async () => {
		const store = new HostStore();
		await store.connect();
		lastSubscription().onMessage.onmessage([snapshot(1)]);
		storeAck.mockClear();

		lastSubscription().onMessage.onmessage([patch(5, [{ id: 0 }])]);

		expect(storeSubscribe).toHaveBeenCalledTimes(2);
		expect(storeAck).not.toHaveBeenCalled();
		expect(store.state('host', DIALOGS)).toEqual({ open: [] });
	});

	it('holds the live values on top of the state and acknowledges each batch', async () => {
		const store = new HostStore();
		await store.connect();
		lastSubscription().onMessage.onmessage([snapshot(1, [{ id: 0 }])]);
		storeAck.mockClear();

		lastSubscription().onLive.onmessage([
			{ instance: 'host', interface: DIALOGS, field: 'position', value: 12 }
		]);

		expect(store.state('host', DIALOGS)).toEqual({ open: [{ id: 0 }], position: 12 });
		expect(storeAck).toHaveBeenCalledExactlyOnceWith('live');
	});
});
