/** The store interface the host publishes the deck in. */
export const DECK_INTERFACE = 'streamline:deck@1';

export type DeckSong = { title: string; artist: string | null };

/** What the deck window shows of a `streamline:deck@1` instance. Times are in seconds. */
export type DeckState = {
	/** `null` while the deck is empty. */
	song: DeckSong | null;
	duration: number;
	position: number;
	isReady: boolean;
	isPlaying: boolean;
	isBuffering: boolean;
	/** Linear gain, from 0 to 1.4125 (+3 dB). 1 is 0 dB. */
	volume: number;
	/** When the last song started, in milliseconds since the Unix epoch. `null` before the first. */
	startedAt: number | null;
	/** The load that put the song in the deck, its own for every load. `null` while the deck is empty. */
	loadId: number | null;
	/** The name of the file the deck loads. `null` while it loads none. */
	loadingFile: string | null;
	/** The deck couldn't start, so it has nothing else to say. */
	startFailed: boolean;
};

export type LoadFailed = { reason: string; file: string; byModule: boolean };

type Fields = Record<string, unknown>;

const isFields = (value: unknown): value is Fields => typeof value === 'object' && value !== null;

const seconds = (value: unknown) => (typeof value === 'number' && value >= 0 ? value : 0);

function readSong(value: unknown): DeckSong | null {
	if (!isFields(value) || typeof value.title !== 'string') return null;
	return { title: value.title, artist: typeof value.artist === 'string' ? value.artist : null };
}

/** `undefined` until the host has published the deck. */
export function readDeckState(state: Fields | undefined): DeckState | undefined {
	if (!state) return undefined;
	return {
		song: readSong(state.currentSong),
		duration: seconds(state.duration),
		position: seconds(state.position),
		isReady: state.isReady === true,
		isPlaying: state.isPlaying === true,
		isBuffering: state.isBuffering === true,
		volume: typeof state.volume === 'number' ? state.volume : 1,
		startedAt: typeof state.lastStartedAt === 'number' ? state.lastStartedAt : null,
		loadId: typeof state.loadId === 'number' ? state.loadId : null,
		loadingFile: typeof state.loadingFile === 'string' ? state.loadingFile : null,
		startFailed: state.startFailed === true
	};
}

/** The payload of the `loadFailed` event. */
export function readLoadFailed(payload: unknown): LoadFailed {
	const fields = isFields(payload) ? payload : {};
	return {
		reason: typeof fields.reason === 'string' ? fields.reason : 'unknown',
		file: typeof fields.file === 'string' ? fields.file : '',
		byModule: fields.byModule === true
	};
}
