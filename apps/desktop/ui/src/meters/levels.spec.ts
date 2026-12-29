import { describe, expect, it } from 'vitest';
import { PeakHold, readLevel, shareOf, SILENCE, toDb } from './levels';

describe('the marker of a meter', () => {
	it('holds the highest level for two seconds, and then falls 10 dB per second', () => {
		const hold = new PeakHold();
		expect(hold.next(1000, 0.5, 0.5).heldDb).toBeCloseTo(-6.02);

		expect(hold.next(2000, 0.1, 0.1)).toMatchObject({ barDb: -20, isClipping: false });
		expect(hold.next(3000, 0.1, 0.1).heldDb).toBeCloseTo(-6.02);
		expect(hold.next(3500, 0.1, 0.1).heldDb).toBeCloseTo(-11.02);
		expect(hold.next(9000, 0.1, 0.1).heldDb).toBe(-20);
	});

	it('says for two seconds that the peak clipped', () => {
		const hold = new PeakHold();

		expect(hold.next(0, 0.5, 1).isClipping).toBe(true);
		expect(hold.next(2000, 0.5, 0.5).isClipping).toBe(true);
		expect(hold.next(2001, 0.5, 0.5).isClipping).toBe(false);
	});
});

it('puts a level on a scale from -60 dB to full', () => {
	expect(shareOf(toDb(0))).toBe(0);
	expect(shareOf(toDb(1))).toBe(1);
	expect(shareOf(toDb(4))).toBe(1);
	expect(shareOf(toDb(10 ** -1.5))).toBeCloseTo(0.5);
});

it('reads a level that is far too loud as one that the marker soon falls from', () => {
	const { peak, rms } = readLevel({ peak: [1e308, 2], rms: [1e308, 2] });
	expect([peak[1], rms[1]]).toEqual([2, 2]);

	const hold = new PeakHold();
	hold.next(0, rms[0], peak[0]);
	hold.next(2001, 0, 0);
	expect(hold.next(16_000, 0, 0).heldDb).toBe(-60);
});

it('reads a level that is none as silence', () => {
	expect(readLevel({ peak: [0.5, 0.25], rms: [0.4, 0.2] })).toEqual({
		peak: [0.5, 0.25],
		rms: [0.4, 0.2]
	});
	for (const wrong of [undefined, null, 3, 'loud', {}, { peak: [1], rms: ['a', 2] }]) {
		expect(readLevel(wrong)).toEqual(SILENCE);
	}
});
