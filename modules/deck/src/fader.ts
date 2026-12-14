/**
 * The volume fader of a deck, as a mixer channel has it: silence at the bottom, 0 dB three
 * quarters up, and +3 dB at the top. From -60 dB up to 0 dB the travel is linear in dB, so equal
 * steps of the fader sound like equal steps in loudness. Below -60 dB the gain runs straight down
 * to silence. Above 0 dB the travel is finer, to set a boost by ear.
 */

/** +3 dB as a linear gain. The host refuses more: `MAX_VOLUME` in `crates/audio/src/player.rs`. */
export const MAX_GAIN = 1.4125375446227544;

const MAX_DECIBELS = 3;
const FLOOR_DECIBELS = -60;
const UNITY_POSITION = 0.75;
const FLOOR_POSITION = 0.05;
const FLOOR_GAIN = 10 ** (FLOOR_DECIBELS / 20);

const decibelsToGain = (decibels: number) => 10 ** (decibels / 20);

/** `-Infinity` for silence. */
export const gainToDecibels = (gain: number) => (gain > 0 ? 20 * Math.log10(gain) : -Infinity);

/** The linear gain for a fader position from 0 (bottom) to 1 (top). */
export function positionToGain(position: number): number {
	if (position <= 0) return 0;
	if (position >= 1) return MAX_GAIN;
	if (position >= UNITY_POSITION) {
		return decibelsToGain((MAX_DECIBELS * (position - UNITY_POSITION)) / (1 - UNITY_POSITION));
	}
	if (position >= FLOOR_POSITION) {
		return decibelsToGain(
			(FLOOR_DECIBELS * (UNITY_POSITION - position)) / (UNITY_POSITION - FLOOR_POSITION)
		);
	}
	return (FLOOR_GAIN * position) / FLOOR_POSITION;
}

/** The fader position from 0 (bottom) to 1 (top) of a linear gain. */
export function gainToPosition(gain: number): number {
	if (gain <= 0) return 0;
	if (gain >= MAX_GAIN) return 1;
	if (gain >= 1) {
		return UNITY_POSITION + (gainToDecibels(gain) / MAX_DECIBELS) * (1 - UNITY_POSITION);
	}
	if (gain >= FLOOR_GAIN) {
		return (
			UNITY_POSITION - (gainToDecibels(gain) / FLOOR_DECIBELS) * (UNITY_POSITION - FLOOR_POSITION)
		);
	}
	return (gain / FLOOR_GAIN) * FLOOR_POSITION;
}
