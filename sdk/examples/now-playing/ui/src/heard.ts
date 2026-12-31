import type { NowPlayingSourceSong, NowPlayingSourceState } from '@streamline/components';

/**
 * The song that can be heard now: that of the source that started last among those that play. A
 * source can have any field missing, such as a deck that couldn't start.
 */
export const heardSong = (
	sources: ReadonlyMap<string, Partial<NowPlayingSourceState>>
): NowPlayingSourceSong | undefined =>
	[...sources.values()]
		.filter((source) => source.isPlaying && source.nowPlaying)
		.sort((one, other) => (other.lastStartedAt ?? 0) - (one.lastStartedAt ?? 0))[0]?.nowPlaying ??
	undefined;
