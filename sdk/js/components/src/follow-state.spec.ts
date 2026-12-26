import { describe, expect, it, vi } from 'vitest';
import { followState } from './follow-state';
import type { HostApi, StateMessage } from './host-api';

const DECK = 'streamline:deck@1';

interface Deck {
	isPlaying: boolean;
	position: number;
}

/** A `hostApi` with a subscription that the test sends messages to. */
function fakeHost() {
	const stop = vi.fn();
	let tell: (message: StateMessage) => void = () => {};
	const subscribe = vi.fn((_interfaces: readonly string[], listener: typeof tell) => {
		tell = listener;
		return stop;
	});
	return {
		hostApi: { state: { subscribe } } as unknown as HostApi,
		subscribe,
		stop,
		tell: (message: StateMessage) => tell(message)
	};
}

const deck = (instance: string) => ({ instance, interface: DECK });

describe('followState', () => {
	it('gives the state of every instance, from the snapshot on', () => {
		const { hostApi, subscribe, tell } = fakeHost();
		const listener = vi.fn();
		followState<Deck>(hostApi, DECK, listener);
		expect(subscribe).toHaveBeenCalledExactlyOnceWith([DECK], expect.any(Function));
		expect(listener).not.toHaveBeenCalled();

		tell({
			kind: 'snapshot',
			entries: [
				{ ...deck('deck-1'), state: { isPlaying: true } },
				{ ...deck('deck-2'), state: { isPlaying: false } }
			]
		});

		expect(listener).toHaveBeenLastCalledWith(
			new Map([
				['deck-1', { isPlaying: true }],
				['deck-2', { isPlaying: false }]
			])
		);
	});

	it('follows changes, live values, new instances and those that are gone', () => {
		const { hostApi, tell } = fakeHost();
		const listener = vi.fn();
		followState<Deck>(hostApi, DECK, listener);
		tell({ kind: 'snapshot', entries: [{ ...deck('deck-1'), state: { isPlaying: true } }] });

		tell({ kind: 'live', ...deck('deck-1'), changes: { position: 3 } });
		expect(listener).toHaveBeenLastCalledWith(
			new Map([['deck-1', { isPlaying: true, position: 3 }]])
		);

		tell({ kind: 'patch', ...deck('deck-2'), changes: {} });
		tell({ kind: 'patch', ...deck('deck-1'), changes: { isPlaying: false } });
		expect(listener).toHaveBeenLastCalledWith(
			new Map([
				['deck-1', { isPlaying: false, position: 3 }],
				['deck-2', {}]
			])
		);

		tell({ kind: 'removed', ...deck('deck-1') });
		expect(listener).toHaveBeenLastCalledWith(new Map([['deck-2', {}]]));
	});

	it('forgets what it had when a new snapshot comes', () => {
		const { hostApi, tell } = fakeHost();
		const listener = vi.fn();
		followState<Deck>(hostApi, DECK, listener);
		tell({ kind: 'snapshot', entries: [{ ...deck('deck-1'), state: { position: 1 } }] });

		tell({ kind: 'snapshot', entries: [{ ...deck('deck-2'), state: { isPlaying: true } }] });

		expect(listener).toHaveBeenLastCalledWith(new Map([['deck-2', { isPlaying: true }]]));
	});

	it('leaves what it gave before as it is, so a UI can compare the two', () => {
		const { hostApi, tell } = fakeHost();
		const given: ReadonlyMap<string, Partial<Deck>>[] = [];
		followState<Deck>(hostApi, DECK, (states) => given.push(states));
		tell({ kind: 'snapshot', entries: [{ ...deck('deck-1'), state: { position: 1 } }] });

		tell({ kind: 'live', ...deck('deck-1'), changes: { position: 2 } });

		expect(given.map((states) => states.get('deck-1'))).toEqual([{ position: 1 }, { position: 2 }]);
	});

	it('says nothing about events and kinds of a later version', () => {
		const { hostApi, tell } = fakeHost();
		const listener = vi.fn();
		followState<Deck>(hostApi, DECK, listener);

		tell({ kind: 'event', ...deck('deck-1'), event: 'ended', payload: { loadId: 1 } });
		tell({ kind: 'renamed', ...deck('deck-1') } as unknown as StateMessage);

		expect(listener).not.toHaveBeenCalled();
	});

	it('returns what stops it', () => {
		const { hostApi, stop } = fakeHost();

		followState(hostApi, DECK, () => {})();

		expect(stop).toHaveBeenCalledOnce();
	});
});
