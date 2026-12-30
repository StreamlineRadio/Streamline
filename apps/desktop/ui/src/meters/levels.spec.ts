import { PeakHold } from '@streamline/components/internal';
import { expect, it } from 'vitest';
import { readLevel, SILENCE } from './levels';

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
