import { describe, expect, it } from 'vitest';
import { readDropped } from './file-drop';

describe('readDropped', () => {
	it('reads the paths and the place of a drop', () => {
		expect(readDropped({ paths: ['/music/a.wav'], x: 40.5, y: 30 })).toEqual({
			paths: ['/music/a.wav'],
			x: 40.5,
			y: 30
		});
	});

	it('reads a drop without paths', () => {
		expect(readDropped({ paths: [], x: 0, y: 0 })).toEqual({ paths: [], x: 0, y: 0 });
	});

	it('reads anything else as no drop', () => {
		for (const payload of [
			undefined,
			null,
			'/music/a.wav',
			{},
			{ paths: '/music/a.wav', x: 1, y: 1 },
			{ paths: ['/music/a.wav', 7], x: 1, y: 1 },
			{ paths: ['/music/a.wav'], x: '1', y: 1 },
			{ paths: ['/music/a.wav'], x: 1, y: Number.NaN },
			{ paths: ['/music/a.wav'], x: Number.POSITIVE_INFINITY, y: 1 }
		]) {
			expect(readDropped(payload)).toBeNull();
		}
	});
});
