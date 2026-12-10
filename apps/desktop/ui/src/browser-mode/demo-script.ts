import type { StoreScript } from './scripted-store';

const DECK = 'streamline:deck@1';
const PLAY_SECONDS = 10;
const START_MS = 1000;

/** A deck that starts after a second, plays for ten seconds with its position live, and stops. */
export const demoScript: StoreScript = {
	entries: [{ instance: 'deck-a', interface: DECK, state: { isPlaying: false } }],
	steps: [
		{
			atMs: START_MS,
			kind: 'patch',
			instance: 'deck-a',
			interface: DECK,
			changes: { isPlaying: true }
		},
		...Array.from({ length: PLAY_SECONDS * 10 }, (_, tick) => ({
			atMs: START_MS + tick * 100,
			kind: 'live' as const,
			values: [{ instance: 'deck-a', interface: DECK, field: 'position', value: tick / 10 }]
		})),
		{
			atMs: START_MS + PLAY_SECONDS * 1000,
			kind: 'patch',
			instance: 'deck-a',
			interface: DECK,
			changes: { isPlaying: false }
		}
	]
};
