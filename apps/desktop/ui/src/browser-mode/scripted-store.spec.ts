import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { LiveValue, StoreMessage } from '../lib/bindings';
import { createScriptedStore, type ScriptedStore, type StoreScript } from './scripted-store';

const DECK = 'streamline:deck@1';

const script: StoreScript = {
	entries: [{ instance: 'deck-a', interface: DECK, state: { isPlaying: false } }],
	steps: [
		{
			atMs: 100,
			kind: 'patch',
			instance: 'deck-a',
			interface: DECK,
			changes: { isPlaying: true }
		},
		{
			atMs: 200,
			kind: 'live',
			values: [{ instance: 'deck-a', interface: DECK, field: 'position', value: 0.2 }]
		},
		{
			atMs: 300,
			kind: 'event',
			instance: 'deck-a',
			interface: DECK,
			event: 'ended',
			payload: null
		},
		{ atMs: 400, kind: 'removed', instance: 'deck-a', interface: DECK }
	]
};

function subscribe(store: ScriptedStore) {
	const messages: StoreMessage[] = [];
	const live: LiveValue[][] = [];
	store.subscribe(
		(message) => messages.push(message),
		(values) => live.push(values)
	);
	return { messages, live };
}

describe('scripted store', () => {
	beforeEach(() => {
		vi.useFakeTimers();
	});

	afterEach(() => {
		vi.useRealTimers();
	});

	it('sends a snapshot, then each scripted change in seq order', () => {
		const store = createScriptedStore(script);
		const { messages, live } = subscribe(store);

		store.play();
		vi.advanceTimersByTime(400);

		expect(messages).toEqual([
			{ kind: 'snapshot', epoch: 1, seq: 0, entries: script.entries },
			{
				kind: 'patch',
				epoch: 1,
				seq: 1,
				instance: 'deck-a',
				interface: DECK,
				changes: { isPlaying: true }
			},
			{
				kind: 'event',
				epoch: 1,
				seq: 2,
				instance: 'deck-a',
				interface: DECK,
				event: 'ended',
				payload: null
			},
			{ kind: 'removed', epoch: 1, seq: 3, instance: 'deck-a', interface: DECK }
		]);
		expect(live).toEqual([
			[{ instance: 'deck-a', interface: DECK, field: 'position', value: 0.2 }]
		]);
	});

	it('holds each step until its time', () => {
		const store = createScriptedStore(script);
		const { messages } = subscribe(store);

		store.play();
		vi.advanceTimersByTime(99);

		expect(messages.map((message) => message.kind)).toEqual(['snapshot']);
	});

	it('gives a late subscriber a snapshot of the state so far', () => {
		const store = createScriptedStore(script);
		store.play();
		vi.advanceTimersByTime(100);

		const { messages } = subscribe(store);

		expect(messages).toEqual([
			{
				kind: 'snapshot',
				epoch: 1,
				seq: 1,
				entries: [{ instance: 'deck-a', interface: DECK, state: { isPlaying: true } }]
			}
		]);
		expect(script.entries[0].state).toEqual({ isPlaying: false });
	});

	it('drops removed entries from the snapshot', () => {
		const store = createScriptedStore(script);
		store.play();
		vi.advanceTimersByTime(400);

		const { messages } = subscribe(store);

		expect(messages).toEqual([{ kind: 'snapshot', epoch: 1, seq: 3, entries: [] }]);
	});
});
