export type ChannelLevels = readonly [left: number, right: number];

/** What a meter shows, linear: 0 is silence and 1 is full scale. */
export interface Level {
	peak: ChannelLevels;
	rms: ChannelLevels;
}

export const SILENCE: Level = { peak: [0, 0], rms: [0, 0] };

export const FLOOR_DB = -60;
const CLIPPING_DB = -0.1;
const HOLD_MS = 2000;
const FALL_DB_PER_SECOND = 10;
/** 60 dB over full scale. From more than that, the marker of a meter would take minutes to fall. */
const LOUDEST = 1000;

export const toDb = (linear: number) =>
	linear > 0 ? Math.max(FLOOR_DB, 20 * Math.log10(linear)) : FLOOR_DB;

/** How far along the meter this is, from 0 to 1. */
export const shareOf = (db: number) => Math.min(1, (db - FLOOR_DB) / -FLOOR_DB);

/** What one channel of a meter shows at a moment. */
export interface ChannelPicture {
	barDb: number;
	/** The marker: the highest level of the bar, held, then falling. */
	heldDb: number;
	isClipping: boolean;
}

/** The marker of one channel, which goes on after the level has changed. */
export class PeakHold {
	#heldDb = FLOOR_DB;
	#heldAt = 0;
	#clippedAt = -Infinity;
	#previous: number | undefined;

	/** `now` is that of the animation frame. The bar follows the RMS, the clipping the peak. */
	next(now: number, rms: number, peak: number): ChannelPicture {
		const elapsedSeconds = (now - (this.#previous ?? now)) / 1000;
		this.#previous = now;
		const barDb = toDb(rms);
		if (barDb >= this.#heldDb) {
			this.#heldDb = barDb;
			this.#heldAt = now;
		} else if (now - this.#heldAt > HOLD_MS) {
			this.#heldDb = Math.max(barDb, this.#heldDb - FALL_DB_PER_SECOND * elapsedSeconds);
		}
		if (toDb(peak) >= CLIPPING_DB) this.#clippedAt = now;
		return { barDb, heldDb: this.#heldDb, isClipping: now - this.#clippedAt <= HOLD_MS };
	}
}

/** The level that the state of an instance has. Nothing checks that of a plugin. */
export function readLevel(value: unknown): Level {
	const { peak, rms } = (value ?? {}) as Record<string, unknown>;
	return { peak: readChannels(peak), rms: readChannels(rms) };
}

const readChannels = (value: unknown): ChannelLevels =>
	Array.isArray(value) && value.length === 2 && value.every(Number.isFinite)
		? [Math.min(LOUDEST, value[0]), Math.min(LOUDEST, value[1])]
		: [0, 0];
