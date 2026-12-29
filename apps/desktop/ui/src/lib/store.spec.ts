import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { LiveValue, StoreMessage, StoreUpdate } from './bindings';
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

const DECK = 'streamline:deck@1';

const event = (seq: number, instance: string, name: string, payload: unknown): StoreMessage => ({
	kind: 'event',
	epoch: 1,
	seq,
	instance,
	interface: DECK,
	event: name,
	payload
});

const deckSnapshot = (seq: number, position: number): StoreMessage => ({
	kind: 'snapshot',
	epoch: 1,
	seq,
	entries: [{ instance: 'deck', interface: DECK, state: { position } }]
});

const livePosition = (position: number): LiveValue => ({
	instance: 'deck',
	interface: DECK,
	field: 'position',
	value: position
});

/** What the host sends over the channel of the last subscription. */
const hostSends = (messages: StoreMessage[], live: LiveValue[] = []) => {
	const [onUpdate] = storeSubscribe.mock.calls.at(-1) as [
		{ onmessage: (update: StoreUpdate) => void }
	];
	onUpdate.onmessage({ messages, live });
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

		hostSends([snapshot(1), patch(2, [{ id: 0 }])]);

		expect(store.state('host', DIALOGS)).toEqual({ open: [{ id: 0 }] });
		expect(storeAck).toHaveBeenCalledOnce();
	});

	it('lists the state of every instance of an interface', async () => {
		const store = new HostStore();
		await store.connect();
		const instancesOf = () => store.instances(DIALOGS);
		expect(instancesOf()).toEqual([]);

		hostSends([snapshot(1, [{ id: 0 }])]);

		expect(instancesOf()).toEqual([{ open: [{ id: 0 }] }]);
	});

	it('subscribes again instead of acknowledging when a batch leaves a gap', async () => {
		const store = new HostStore();
		await store.connect();
		hostSends([snapshot(1)]);
		storeAck.mockClear();

		hostSends([patch(5, [{ id: 0 }])]);

		expect(storeSubscribe).toHaveBeenCalledTimes(2);
		expect(storeAck).not.toHaveBeenCalled();
		expect(store.state('host', DIALOGS)).toEqual({ open: [] });
	});

	it('subscribes again when the host says that updates got lost, until it is stopped', () => {
		const store = new HostStore();
		const stop = store.stayConnected();
		expect(storeSubscribe).toHaveBeenCalledOnce();

		window.dispatchEvent(new Event('host-updates-lost'));
		expect(storeSubscribe).toHaveBeenCalledTimes(2);

		stop();
		window.dispatchEvent(new Event('host-updates-lost'));
		expect(storeSubscribe).toHaveBeenCalledTimes(2);
	});

	it('says so each time it is subscribed again, until nobody asks any more', async () => {
		const store = new HostStore();
		await store.connect();
		const onConnect = vi.fn(() => expect(storeSubscribe).toHaveBeenCalledTimes(2));
		const stop = store.onConnect(onConnect);

		hostSends([patch(5, [{ id: 0 }])]);
		expect(onConnect).not.toHaveBeenCalled();
		await vi.waitFor(() => expect(onConnect).toHaveBeenCalledOnce());

		stop();
		await store.connect();
		expect(onConnect).toHaveBeenCalledOnce();
	});

	it('holds the live values on top of the state and acknowledges each batch', async () => {
		const store = new HostStore();
		await store.connect();
		hostSends([snapshot(1, [{ id: 0 }])]);
		storeAck.mockClear();

		hostSends([], [{ instance: 'host', interface: DIALOGS, field: 'position', value: 12 }]);

		expect(store.state('host', DIALOGS)).toEqual({ open: [{ id: 0 }], position: 12 });
		expect(storeAck).toHaveBeenCalledOnce();
	});

	it('shows the live value that comes with an older snapshot', async () => {
		const store = new HostStore();
		await store.connect();

		hostSends([deckSnapshot(1, 5)], [livePosition(6)]);

		expect(store.state('deck', DECK)).toEqual({ position: 6 });
	});

	it('shows the snapshot that comes after an older live value', async () => {
		const store = new HostStore();
		await store.connect();
		hostSends([deckSnapshot(1, 4)], [livePosition(5)]);

		hostSends([deckSnapshot(2, 6)]);

		expect(store.state('deck', DECK)).toEqual({ position: 6 });
	});

	it('keeps the live value of an entry that comes with its announcement', async () => {
		const store = new HostStore();
		await store.connect();
		hostSends([snapshot(1)]);

		hostSends(
			[{ kind: 'patch', epoch: 1, seq: 2, instance: 'deck', interface: DECK, changes: {} }],
			[livePosition(6)]
		);

		expect(store.state('deck', DECK)).toEqual({ position: 6 });
	});

	it('hands the events of an instance to its listeners until they stop listening', async () => {
		const store = new HostStore();
		await store.connect();
		const heard = vi.fn();
		const stopListening = store.onEvent('deck', DECK, 'loadFailed', heard);
		hostSends([
			snapshot(1),
			event(2, 'deck', 'loadFailed', { reason: 'empty' }),
			event(3, 'other', 'loadFailed', { reason: 'corrupt' }),
			event(4, 'deck', 'ended', null)
		]);

		stopListening();
		hostSends([event(5, 'deck', 'loadFailed', { reason: 'missing' })]);

		expect(heard).toHaveBeenCalledExactlyOnceWith({ reason: 'empty' });
	});

	it('goes on with the batch and acknowledges it when a listener throws', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		const store = new HostStore();
		await store.connect();
		const heard = vi.fn();
		store.onEvent('deck', DECK, 'ended', () => {
			throw new Error('a bug in a listener');
		});
		store.onEvent('deck', DECK, 'ended', heard);

		hostSends([snapshot(1), event(2, 'deck', 'ended', null), patch(3, [{ id: 0 }])]);

		expect(heard).toHaveBeenCalledOnce();
		expect(store.state('host', DIALOGS)).toEqual({ open: [{ id: 0 }] });
		expect(storeAck).toHaveBeenCalledOnce();
		expect(warn).toHaveBeenCalledOnce();
		warn.mockRestore();
	});

	it('hands every state an entry has to its listeners, also when changes arrive together', async () => {
		const store = new HostStore();
		await store.connect();
		const heard = vi.fn();
		const stopListening = store.onState('host', DIALOGS, heard);
		hostSends([
			snapshot(1, [{ id: 0 }]),
			patch(2, [{ id: 1 }]),
			{
				kind: 'patch',
				epoch: 1,
				seq: 3,
				instance: 'other',
				interface: DIALOGS,
				changes: { open: [] }
			},
			patch(4, [])
		]);

		stopListening();
		hostSends([patch(5, [{ id: 2 }])]);

		expect(heard.mock.calls).toEqual([
			[undefined],
			[{ open: [{ id: 0 }] }],
			[{ open: [{ id: 1 }] }],
			[{ open: [] }]
		]);
	});

	it('hands the state the entry has now to a new listener at once', async () => {
		const store = new HostStore();
		await store.connect();
		hostSends([snapshot(1, [{ id: 0 }])]);
		const heard = vi.fn();

		store.onState('host', DIALOGS, heard);
		store.onState('host', 'streamline:unknown@1', heard);

		expect(heard.mock.calls).toEqual([[{ open: [{ id: 0 }] }], [undefined]]);
	});

	it('goes on with the batch when a state listener throws', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		const store = new HostStore();
		await store.connect();
		let calls = 0;
		const heard = vi.fn();
		store.onState('host', DIALOGS, () => {
			if (calls++ > 0) throw new Error('a bug in a listener');
		});
		store.onState('host', DIALOGS, heard);

		hostSends([snapshot(1), patch(2, [{ id: 0 }])]);

		expect(heard).toHaveBeenCalledTimes(3);
		expect(storeAck).toHaveBeenCalledOnce();
		expect(warn).toHaveBeenCalled();
		warn.mockRestore();
	});

	it('drops the events after a gap, since it subscribes again', async () => {
		const store = new HostStore();
		await store.connect();
		const heard = vi.fn();
		store.onEvent('deck', DECK, 'ended', heard);
		hostSends([snapshot(1)]);

		hostSends([event(5, 'deck', 'ended', null)]);

		expect(heard).not.toHaveBeenCalled();
	});
});
