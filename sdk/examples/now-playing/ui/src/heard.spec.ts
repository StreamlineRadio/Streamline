import type { NowPlayingSourceState } from '@streamline/components';
import { describe, expect, it } from 'vitest';
import { heardSong } from './heard';

const source = (
	title: string,
	state: Partial<NowPlayingSourceState> = {}
): Partial<NowPlayingSourceState> => ({
	nowPlaying: { title, artist: null, album: null },
	isPlaying: true,
	lastStartedAt: 1000,
	sendMetadata: true,
	...state
});

const titleOf = (...sources: Partial<NowPlayingSourceState>[]) =>
	heardSong(new Map(sources.map((state, index) => [`source-${index}`, state])))?.title;

describe('the song that can be heard now', () => {
	it('is none without sources', () => {
		expect(titleOf()).toBeUndefined();
	});

	it('is none while no source plays, also with a paused song', () => {
		expect(titleOf(source('Paused', { isPlaying: false }))).toBeUndefined();
	});

	it('is that of the source that started last among those that play', () => {
		const older = source('Older', { lastStartedAt: 1000 });
		const newer = source('Newer', { lastStartedAt: 2000 });
		const paused = source('Paused', { lastStartedAt: 3000, isPlaying: false });

		expect(titleOf(older, newer, paused)).toBe('Newer');
		expect(titleOf(newer, paused, older)).toBe('Newer');
	});

	it('also comes from a source whose title may not go to the listeners', () => {
		expect(titleOf(source('Cue', { sendMetadata: false }))).toBe('Cue');
	});

	it('passes over a source without a title', () => {
		const older = source('Older');
		const untitled = source('', { nowPlaying: null, lastStartedAt: 2000 });

		expect(titleOf(older, untitled)).toBe('Older');
	});

	it('takes a source that can not say when it started for the oldest', () => {
		const unknown = source('Unknown', { lastStartedAt: null });

		expect(titleOf(unknown)).toBe('Unknown');
		expect(titleOf(unknown, source('Older'))).toBe('Older');
	});

	it('passes over a source with fields that are missing, such as a deck that could not start', () => {
		expect(titleOf({}, source('Older'))).toBe('Older');
	});
});
