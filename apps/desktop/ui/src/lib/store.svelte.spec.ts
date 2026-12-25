import { flushSync } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { LiveValue, StoreMessage, StoreUpdate } from './bindings';
import { HostStore } from './store.svelte';

const { storeSubscribe, storeAck } = vi.hoisted(() => ({
	storeSubscribe: vi.fn(),
	storeAck: vi.fn()
}));

vi.mock('./bindings', () => ({ commands: { storeSubscribe, storeAck } }));
vi.mock('@tauri-apps/api/core', () => ({
	Channel: class {
		onmessage: (payload: unknown) => void = () => {};
	}
}));

const DECK = 'streamline:deck@1';
const METERS = 'streamline:meters@1';
const ENCODER = 'streamline:encoder@1';

type Entry = { instance: string; interface: string; state: Record<string, unknown> };

const deckA: Entry = { instance: 'deck-a', interface: DECK, state: { volume: 1 } };
const deckB: Entry = { instance: 'deck-b', interface: DECK, state: { volume: 1 } };
const master: Entry = { instance: 'master', interface: METERS, state: { rms: 0 } };

const snapshot = (seq: number, entries: Entry[], epoch = 1): StoreMessage => ({
	kind: 'snapshot',
	epoch,
	seq,
	entries
});

const patch = (seq: number, instance: string, changes: Record<string, unknown>): StoreMessage => ({
	kind: 'patch',
	epoch: 1,
	seq,
	instance,
	interface: instance === 'master' ? METERS : DECK,
	changes
});

const live = (instance: string, field: string, value: unknown): LiveValue => ({
	instance,
	interface: instance === 'master' ? METERS : DECK,
	field,
	value
});

const stoppers: (() => void)[] = [];

/** Runs `read` as a reader of the store would, and gives what it read each time it ran. */
function watch<Reading>(read: () => Reading): Reading[] {
	const readings: Reading[] = [];
	stoppers.push(
		$effect.root(() => {
			$effect(() => {
				readings.push(read());
			});
		})
	);
	flushSync();
	return readings;
}

async function connectedStore(entries: Entry[]) {
	const store = new HostStore();
	await store.connect();
	const [onUpdate] = storeSubscribe.mock.calls.at(-1) as [
		{ onmessage: (update: StoreUpdate) => void }
	];
	onUpdate.onmessage({ messages: [snapshot(1, entries)], live: [] });
	return {
		store,
		send: (...messages: StoreMessage[]) => {
			onUpdate.onmessage({ messages, live: [] });
			flushSync();
		},
		sendLive: (...values: LiveValue[]) => {
			onUpdate.onmessage({ messages: [], live: values });
			flushSync();
		}
	};
}

describe('HostStore readers', () => {
	beforeEach(() => {
		storeSubscribe.mockReset();
		storeSubscribe.mockResolvedValue(undefined);
		storeAck.mockReset();
		storeAck.mockResolvedValue(undefined);
	});

	afterEach(() => stoppers.splice(0).forEach((stop) => stop()));

	it('does not run a reader of one entry for a patch of another', async () => {
		const { store, send } = await connectedStore([deckA, deckB, master]);
		const readings = watch(() => store.state('deck-a', DECK)?.volume);

		send(patch(2, 'deck-b', { volume: 0.5 }));
		send(patch(3, 'master', { rms: 0.2 }));

		expect(readings).toEqual([1]);
	});

	it('does not run a reader of one entry for the live values of another', async () => {
		const { store, sendLive } = await connectedStore([deckA, master]);
		const readings = watch(() => store.state('deck-a', DECK)?.volume);
		const meterReadings = watch(() => store.state('master', METERS)?.rms);

		sendLive(live('master', 'rms', 0.1));
		sendLive(live('master', 'rms', 0.2));

		expect(readings).toEqual([1]);
		expect(meterReadings).toEqual([0, 0.1, 0.2]);
	});

	it('runs a reader of an entry again for a patch of it, and for its live values', async () => {
		const { store, send, sendLive } = await connectedStore([deckA, deckB]);
		const readings = watch(() => store.state('deck-a', DECK));

		send(patch(2, 'deck-a', { volume: 0.5 }));
		sendLive(live('deck-a', 'position', 3));

		expect(readings).toEqual([{ volume: 1 }, { volume: 0.5 }, { volume: 0.5, position: 3 }]);
	});

	it('shows the messages of a batch to a reader of two entries together', async () => {
		const { store, send } = await connectedStore([deckA, deckB]);
		const readings = watch(() => [
			store.state('deck-a', DECK)?.volume,
			store.state('deck-b', DECK)?.volume
		]);

		send(patch(2, 'deck-a', { volume: 0.2 }), patch(3, 'deck-b', { volume: 0.8 }));

		expect(readings).toEqual([
			[1, 1],
			[0.2, 0.8]
		]);
	});

	it('shows a new snapshot to the readers whole, and an entry that is not in it as gone', async () => {
		const { store, send } = await connectedStore([deckA, deckB]);
		const readings = watch(() => [
			store.state('deck-a', DECK)?.volume,
			store.state('deck-b', DECK)?.volume
		]);

		send(snapshot(10, [{ ...deckA, state: { volume: 0.3 } }], 2));

		expect(readings).toEqual([
			[1, 1],
			[0.3, undefined]
		]);
		expect(store.state('deck-b', DECK)).toBeUndefined();
	});

	it('runs a reader of an entry that is not there yet when it comes', async () => {
		const { store, send } = await connectedStore([deckA]);
		const readings = watch(() => store.state('deck-b', DECK)?.volume);

		send(patch(2, 'deck-b', { volume: 0.4 }));

		expect(readings).toEqual([undefined, 0.4]);
	});

	it('does not run a reader of an entry that is not there for the other entries', async () => {
		const { store, send, sendLive } = await connectedStore([deckA, master]);
		const readings = watch(() => store.state('deck-b', DECK)?.volume);

		sendLive(live('master', 'rms', 0.1));
		sendLive(live('deck-a', 'position', 3));
		send(patch(2, 'master', { rms: 0.2 }), patch(3, 'deck-a', { volume: 0.5 }));

		expect(readings).toEqual([undefined]);
	});

	it('runs a reader of an entry that is not there when a snapshot brings it', async () => {
		const { store, send } = await connectedStore([deckA]);
		const readings = watch(() => store.state('deck-b', DECK)?.volume);

		send(snapshot(10, [deckA, deckB], 2));

		expect(readings).toEqual([undefined, 1]);
	});

	it('runs a reader of an entry that is not there when it comes in the batch an entry goes', async () => {
		const { store, send } = await connectedStore([deckA]);
		const readings = watch(() => store.state('deck-b', DECK)?.volume);
		const instances = watch(() => store.instances(DECK).map((entry) => entry.volume));

		send(
			{ kind: 'removed', epoch: 1, seq: 2, instance: 'deck-a', interface: DECK },
			patch(3, 'deck-b', { volume: 0.4 })
		);

		expect(readings).toEqual([undefined, 0.4]);
		expect(instances).toEqual([[1], [0.4]]);
	});

	it('runs a reader of an entry that goes, and no other', async () => {
		const { store, send } = await connectedStore([deckA, deckB]);
		const readings = watch(() => store.state('deck-a', DECK)?.volume);
		const otherReadings = watch(() => store.state('deck-b', DECK)?.volume);

		send({ kind: 'removed', epoch: 1, seq: 2, instance: 'deck-a', interface: DECK });

		expect(readings).toEqual([1, undefined]);
		expect(otherReadings).toEqual([1]);
	});

	it('leaves the readers alone when a batch leaves a gap, and shows the snapshot that follows', async () => {
		const { store, send } = await connectedStore([deckA]);
		const readings = watch(() => store.state('deck-a', DECK)?.volume);

		send(patch(5, 'deck-a', { volume: 0.5 }));
		expect(readings).toEqual([1]);

		const [onUpdate] = storeSubscribe.mock.calls.at(-1) as [
			{ onmessage: (update: StoreUpdate) => void }
		];
		onUpdate.onmessage({
			messages: [snapshot(9, [{ ...deckA, state: { volume: 0.5 } }], 2)],
			live: []
		});
		flushSync();

		expect(readings).toEqual([1, 0.5]);
	});

	it('listens once for an effect that calls onState, whatever the entry does', async () => {
		const { store, send } = await connectedStore([deckA]);
		const heard = vi.fn();
		stoppers.push(
			$effect.root(() => {
				$effect(() => store.onState('deck-a', DECK, heard));
			})
		);
		flushSync();

		send(patch(2, 'deck-a', { volume: 0.5 }));
		send(patch(3, 'deck-a', { volume: 0.7 }));

		expect(heard.mock.calls).toEqual([[{ volume: 1 }], [{ volume: 0.5 }], [{ volume: 0.7 }]]);
	});

	it('does not run a reader of the instances of an interface for the entries of another', async () => {
		const encoder = { instance: 'main', interface: ENCODER, state: { state: 'live' } };
		const { store, send, sendLive } = await connectedStore([deckA, master, encoder]);
		const readings = watch(() => store.instances(ENCODER).map((entry) => entry.state));

		sendLive(live('master', 'rms', 0.1));
		send(patch(2, 'deck-a', { volume: 0.5 }));
		expect(readings).toEqual([['live']]);

		send({
			kind: 'patch',
			epoch: 1,
			seq: 3,
			instance: 'backup',
			interface: ENCODER,
			changes: { state: 'failed' }
		});

		expect(readings).toEqual([['live'], ['live', 'failed']]);
	});
});
