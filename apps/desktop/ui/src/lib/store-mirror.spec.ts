import { describe, expect, it } from 'vitest';
import type { LiveValue, StoreMessage } from './bindings';
import { StoreMirror } from './store-mirror';

const DIALOGS = 'streamline:dialogs@1';

const snapshot = (seq: number, epoch = 7): StoreMessage => ({
	kind: 'snapshot',
	epoch,
	seq,
	entries: [{ instance: 'host', interface: DIALOGS, state: { open: [] } }]
});

const patch = (seq: number, changes: Record<string, unknown>, epoch = 7): StoreMessage => ({
	kind: 'patch',
	epoch,
	seq,
	instance: 'host',
	interface: DIALOGS,
	changes
});

describe('StoreMirror', () => {
	it('knows nothing before the first snapshot', () => {
		expect(new StoreMirror().state('host', DIALOGS)).toBeUndefined();
	});

	it('holds the state a snapshot carries', () => {
		const mirror = new StoreMirror();

		expect(mirror.apply(snapshot(4))).toBe(true);

		expect(mirror.state('host', DIALOGS)).toEqual({ open: [] });
	});

	it('merges the patches that follow in order', () => {
		const mirror = new StoreMirror();
		mirror.apply(snapshot(4));

		expect(mirror.apply(patch(5, { open: [1] }))).toBe(true);
		expect(mirror.apply(patch(6, { other: true }))).toBe(true);

		expect(mirror.state('host', DIALOGS)).toEqual({ open: [1], other: true });
	});

	it('creates the entry of an instance a patch announces', () => {
		const mirror = new StoreMirror();
		mirror.apply(snapshot(4));

		mirror.apply({
			kind: 'patch',
			epoch: 7,
			seq: 5,
			instance: 'deck-a',
			interface: 'streamline:deck@1',
			changes: { volume: 1 }
		});
		expect(mirror.state('deck-a', 'streamline:deck@1')).toEqual({ volume: 1 });
	});

	it('drops the entry a removal names', () => {
		const mirror = new StoreMirror();
		mirror.apply(snapshot(4));

		const removed: StoreMessage = {
			kind: 'removed',
			epoch: 7,
			seq: 5,
			instance: 'host',
			interface: DIALOGS
		};
		expect(mirror.apply(removed)).toBe(true);

		expect(mirror.state('host', DIALOGS)).toBeUndefined();
	});

	it('moves past an event without changing any state', () => {
		const mirror = new StoreMirror();
		mirror.apply(snapshot(4));

		const event: StoreMessage = {
			kind: 'event',
			epoch: 7,
			seq: 5,
			instance: 'host',
			interface: DIALOGS,
			event: 'ping',
			payload: null
		};
		expect(mirror.apply(event)).toBe(true);
		expect(mirror.apply(patch(6, { open: [2] }))).toBe(true);
	});

	it('sets the live values on the entry they name, next to the sequenced fields', () => {
		const mirror = new StoreMirror();
		mirror.apply(snapshot(4));
		const live = (field: string, value: unknown): LiveValue => ({
			instance: 'host',
			interface: DIALOGS,
			field,
			value
		});

		mirror.applyLive([live('position', 1.5), live('open', [9])]);
		mirror.applyLive([live('position', 2)]);

		expect(mirror.state('host', DIALOGS)).toEqual({ open: [9], position: 2 });
	});

	it('drops a live value for an entry it does not have', () => {
		const mirror = new StoreMirror();
		mirror.apply(snapshot(4));

		mirror.applyLive([{ instance: 'gone', interface: DIALOGS, field: 'position', value: 1 }]);

		expect(mirror.state('gone', DIALOGS)).toBeUndefined();
	});

	it('lists the state of every instance of an interface, and no other', () => {
		const mirror = new StoreMirror();
		const ENCODER = 'streamline:encoder@1';
		mirror.apply({
			kind: 'snapshot',
			epoch: 7,
			seq: 1,
			entries: [
				{ instance: 'main', interface: ENCODER, state: { state: 'live' } },
				{ instance: 'backup', interface: ENCODER, state: { state: 'failed' } },
				{ instance: 'main', interface: DIALOGS, state: { open: [] } }
			]
		});

		expect(mirror.instances(ENCODER)).toEqual([{ state: 'live' }, { state: 'failed' }]);
		expect(mirror.instances('streamline:none@1')).toEqual([]);
	});

	it('needs a resync after a gap', () => {
		const mirror = new StoreMirror();
		mirror.apply(snapshot(4));

		expect(mirror.apply(patch(6, { open: [1] }))).toBe(false);
		expect(mirror.state('host', DIALOGS)).toEqual({ open: [] });
	});

	it('needs a resync after a new epoch', () => {
		const mirror = new StoreMirror();
		mirror.apply(snapshot(4));

		expect(mirror.apply(patch(5, { open: [1] }, 8))).toBe(false);
	});

	it('needs a snapshot before any patch', () => {
		expect(new StoreMirror().apply(patch(1, { open: [1] }))).toBe(false);
	});

	it('follows the sequence across the u32 wrap', () => {
		const mirror = new StoreMirror();
		mirror.apply(snapshot(0xffffffff));

		expect(mirror.apply(patch(0, { open: [1] }))).toBe(true);
	});

	it('takes a fresh snapshot at any position', () => {
		const mirror = new StoreMirror();
		mirror.apply(snapshot(4));

		expect(mirror.apply(snapshot(90, 8))).toBe(true);
		expect(mirror.apply(patch(91, { open: [3] }, 8))).toBe(true);
	});

	it('takes the latest live value into the entry it belongs to', () => {
		const mirror = new StoreMirror();
		mirror.apply(snapshot(4));

		mirror.applyLive([{ instance: 'host', interface: DIALOGS, field: 'position', value: 1.5 }]);

		expect(mirror.state('host', DIALOGS)).toEqual({ open: [], position: 1.5 });
	});

	it('drops a live value of an instance it does not hold, so a late one cannot bring it back', () => {
		const mirror = new StoreMirror();
		mirror.apply(snapshot(4));

		mirror.applyLive([{ instance: 'gone', interface: DIALOGS, field: 'position', value: 1 }]);

		expect(mirror.state('gone', DIALOGS)).toBeUndefined();
	});
});
