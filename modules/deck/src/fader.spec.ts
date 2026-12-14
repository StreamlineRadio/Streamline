import { describe, expect, it } from 'vitest';
import { MAX_GAIN, gainToDecibels, gainToPosition, positionToGain } from './fader';

const decibelsAt = (position: number) => gainToDecibels(positionToGain(position));

describe('the volume fader', () => {
	it('is silent at the bottom, at 0 dB three quarters up and at +3 dB at the top', () => {
		expect(positionToGain(0)).toBe(0);
		expect(positionToGain(0.75)).toBe(1);
		expect(positionToGain(1)).toBe(MAX_GAIN);
		expect(gainToDecibels(MAX_GAIN)).toBeCloseTo(3, 10);
	});

	it('moves the same number of dB for the same stretch of travel from -60 dB up to 0 dB', () => {
		expect(decibelsAt(0.05)).toBeCloseTo(-60);
		expect(decibelsAt(0.4)).toBeCloseTo(-30);
		const stretch = decibelsAt(0.45) - decibelsAt(0.35);
		expect(decibelsAt(0.65) - decibelsAt(0.55)).toBeCloseTo(stretch);
		expect(decibelsAt(0.25) - decibelsAt(0.15)).toBeCloseTo(stretch);
		expect(stretch).toBeGreaterThan(8);
		expect(stretch).toBeLessThan(9);
	});

	it('moves the same number of dB for the same stretch of travel from 0 dB up to +3 dB', () => {
		expect(decibelsAt(0.875)).toBeCloseTo(1.5);
	});

	it('only ever gets louder as it moves up', () => {
		let previous = -1;
		for (let step = 0; step <= 1000; step++) {
			const gain = positionToGain(step / 1000);
			expect(gain).toBeGreaterThan(previous);
			previous = gain;
		}
	});

	it('keeps a position outside the travel at the nearest end', () => {
		expect(positionToGain(-0.5)).toBe(0);
		expect(positionToGain(1.5)).toBe(MAX_GAIN);
	});

	it('gives the position of a gain back, and keeps a gain outside the range at the nearest end', () => {
		for (const position of [0, 0.01, 0.05, 0.2, 0.5, 0.75, 0.8, 0.99, 1]) {
			expect(gainToPosition(positionToGain(position))).toBeCloseTo(position, 10);
		}
		expect(gainToPosition(1)).toBe(0.75);
		expect(gainToPosition(MAX_GAIN * 1.001)).toBe(1);
		expect(gainToPosition(-1)).toBe(0);
	});

	it('has no decibels at silence', () => {
		expect(gainToDecibels(0)).toBe(-Infinity);
		expect(gainToDecibels(1)).toBe(0);
		expect(gainToDecibels(0.5)).toBeCloseTo(-6.0206, 4);
	});
});
