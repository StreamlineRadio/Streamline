/**
 * The volume fader of a deck, with the law of a mixing desk: silence at the bottom, 0 dB three
 * quarters up and +3 dB at the top. Between the marks below, the level runs in a straight line in
 * dB. Below the lowest mark the gain runs straight down to silence.
 */

/** +3 dB as a linear gain. The host refuses more: `MAX_VOLUME` in `crates/audio/src/player.rs`. */
export const MAX_GAIN = 1.4125375446227544;

/** Fader position from 0 (bottom) to 1 (top), and the level there in dB, from low to high. */
const MARKS: readonly (readonly [position: number, decibels: number])[] = [
	[0.05, -50],
	[0.15, -35],
	[0.3, -20],
	[0.5, -10],
	[0.75, 0],
	[1, 3]
];
const [LOWEST_POSITION, LOWEST_DECIBELS] = MARKS[0];
const LOWEST_GAIN = 10 ** (LOWEST_DECIBELS / 20);

/** `-Infinity` for silence. */
export const gainToDecibels = (gain: number) => (gain > 0 ? 20 * Math.log10(gain) : -Infinity);

/** The linear gain for a fader position from 0 (bottom) to 1 (top). */
export function positionToGain(position: number): number {
	if (position <= 0) return 0;
	if (position >= 1) return MAX_GAIN;
	if (position <= LOWEST_POSITION) return (LOWEST_GAIN * position) / LOWEST_POSITION;
	const above = MARKS.findIndex(([markPosition]) => markPosition >= position);
	const [lowerPosition, lowerDecibels] = MARKS[above - 1];
	const [upperPosition, upperDecibels] = MARKS[above];
	const share = (position - lowerPosition) / (upperPosition - lowerPosition);
	return 10 ** ((lowerDecibels + share * (upperDecibels - lowerDecibels)) / 20);
}

/** The fader position from 0 (bottom) to 1 (top) of a linear gain. */
export function gainToPosition(gain: number): number {
	if (gain <= 0) return 0;
	if (gain >= MAX_GAIN) return 1;
	if (gain <= LOWEST_GAIN) return (gain / LOWEST_GAIN) * LOWEST_POSITION;
	const decibels = gainToDecibels(gain);
	const above = MARKS.findIndex(([, markDecibels]) => markDecibels >= decibels);
	const [lowerPosition, lowerDecibels] = MARKS[above - 1];
	const [upperPosition, upperDecibels] = MARKS[above];
	const share = (decibels - lowerDecibels) / (upperDecibels - lowerDecibels);
	return lowerPosition + share * (upperPosition - lowerPosition);
}
