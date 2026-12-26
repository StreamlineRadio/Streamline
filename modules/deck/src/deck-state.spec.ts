import { describe, expect, it } from 'vitest';
import { readDeckState, readLoadFailed } from './deck-state';

const published = {
	currentSong: { id: 'abc', title: 'Song', artist: 'Artist', album: null },
	duration: 180.5,
	isReady: true,
	isPlaying: false,
	isBuffering: false,
	volume: 0.8,
	acceptsFromQueue: false,
	lastStartedAt: 1000,
	loadId: 7,
	loadingFile: 'next.mp3',
	startFailed: false,
	position: 12.3
};

describe('readDeckState', () => {
	it('reads the deck the host published', () => {
		expect(readDeckState(published)).toEqual({
			song: { title: 'Song', artist: 'Artist' },
			duration: 180.5,
			position: 12.3,
			isReady: true,
			isPlaying: false,
			isBuffering: false,
			volume: 0.8,
			startedAt: 1000,
			loadId: 7,
			loadingFile: 'next.mp3',
			startFailed: false
		});
	});

	it('knows of no deck before the host published one', () => {
		expect(readDeckState(undefined)).toBeUndefined();
	});

	it('reads a deck that could not start, of which the host publishes nothing else', () => {
		expect(readDeckState({ startFailed: true })).toMatchObject({ startFailed: true, song: null });
	});

	it('reads an empty deck', () => {
		expect(
			readDeckState({ ...published, currentSong: null, duration: null, position: undefined })
		).toMatchObject({ song: null, duration: 0, position: 0 });
		expect(readDeckState({ ...published, currentSong: null, loadId: null })?.loadId).toBeNull();
	});

	it('reads a deck that loads no file', () => {
		expect(readDeckState({ ...published, loadingFile: null })?.loadingFile).toBeNull();
	});

	it('takes what it cannot read as an empty, paused deck at full volume', () => {
		expect(
			readDeckState({
				currentSong: { title: 7 },
				isPlaying: 'yes',
				volume: '1',
				position: -1,
				loadingFile: 3
			})
		).toEqual({
			song: null,
			duration: 0,
			position: 0,
			isReady: false,
			isPlaying: false,
			isBuffering: false,
			volume: 1,
			startedAt: null,
			loadId: null,
			loadingFile: null,
			startFailed: false
		});
	});
});

describe('readLoadFailed', () => {
	it('reads the reason, the file and whether it was a load of a module', () => {
		expect(readLoadFailed({ reason: 'corrupt', file: 'a.mp3', byModule: true })).toEqual({
			reason: 'corrupt',
			file: 'a.mp3',
			byModule: true
		});
	});

	it('reads anything else as an unknown reason', () => {
		expect(readLoadFailed(null)).toEqual({ reason: 'unknown', file: '', byModule: false });
	});
});
