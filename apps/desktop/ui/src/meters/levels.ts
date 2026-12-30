export type ChannelLevels = readonly [left: number, right: number];

/** What a meter shows, linear: 0 is silence and 1 is full scale. */
export interface Level {
	peak: ChannelLevels;
	rms: ChannelLevels;
}

export const SILENCE: Level = { peak: [0, 0], rms: [0, 0] };

/** 60 dB over full scale. From more than that, the marker of a meter would take minutes to fall. */
const LOUDEST = 1000;

/** The level that the state of an instance has. Nothing checks that of a plugin. */
export function readLevel(value: unknown): Level {
	const { peak, rms } = (value ?? {}) as Record<string, unknown>;
	return { peak: readChannels(peak), rms: readChannels(rms) };
}

const readChannels = (value: unknown): ChannelLevels =>
	Array.isArray(value) && value.length === 2 && value.every(Number.isFinite)
		? [Math.min(LOUDEST, value[0]), Math.min(LOUDEST, value[1])]
		: [0, 0];
