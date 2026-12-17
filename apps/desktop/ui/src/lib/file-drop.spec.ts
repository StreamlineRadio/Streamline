import { describe, expect, it } from 'vitest';
import { readDropped } from './file-drop';

describe('readDropped', () => {
	it('reads the paths and the place of a drop', () => {
		expect(readDropped({ paths: ['/music/a.wav'], x: 40.5, y: 30, shift: false })).toEqual({
			paths: ['/music/a.wav'],
			x: 40.5,
			y: 30,
			shift: false
		});
	});

	it('reads whether Shift was held', () => {
		expect(readDropped({ paths: ['/music/a.wav'], x: 1, y: 2, shift: true })?.shift).toBe(true);
	});

	it('reads a drop without paths', () => {
		expect(readDropped({ paths: [], x: 0, y: 0, shift: false })).toEqual({
			paths: [],
			x: 0,
			y: 0,
			shift: false
		});
	});

	it('reads anything else as no drop', () => {
		for (const payload of [
			undefined,
			null,
			'/music/a.wav',
			{},
			{ paths: '/music/a.wav', x: 1, y: 1, shift: false },
			{ paths: ['/music/a.wav', 7], x: 1, y: 1, shift: false },
			{ paths: ['/music/a.wav'], x: '1', y: 1, shift: false },
			{ paths: ['/music/a.wav'], x: 1, y: Number.NaN, shift: false },
			{ paths: ['/music/a.wav'], x: Number.POSITIVE_INFINITY, y: 1, shift: false },
			{ paths: ['/music/a.wav'], x: 1, y: 1 },
			{ paths: ['/music/a.wav'], x: 1, y: 1, shift: 'yes' }
		]) {
			expect(readDropped(payload)).toBeNull();
		}
	});
});
