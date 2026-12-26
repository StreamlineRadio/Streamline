import { describe, expect, it } from 'vitest';
import { boxAround, clipAround, intersection, outwards, overlaps, without } from './holes';

describe('clipAround', () => {
	it('cuts the holes out of a window, and leaves its shadow', () => {
		const holes = [
			{ x: 10, y: 20, width: 5, height: 60 },
			{ x: 30, y: 20, width: 5, height: 60 }
		];

		expect(clipAround(holes, { width: 200, height: 150 })).toBe(
			'path(evenodd, "M-64 -64h328v278h-328ZM10 20h5v60h-5ZM30 20h5v60h-5Z")'
		);
	});

	it('leaves a window without holes alone', () => {
		expect(clipAround([], { width: 200, height: 150 })).toBeUndefined();
	});
});

it('finds what two rectangles have in common, which can be nothing', () => {
	const first = { x: 0, y: 0, width: 10, height: 10 };

	expect(intersection(first, { x: 5, y: -5, width: 10, height: 10 })).toEqual({
		x: 5,
		y: 0,
		width: 5,
		height: 5
	});
	expect(overlaps(first, { x: 10, y: 0, width: 5, height: 5 })).toBe(false);
	expect(overlaps(first, { x: 9, y: 9, width: 5, height: 5 })).toBe(true);
});

it('cuts others out of a rectangle, and has no part twice', () => {
	const rect = { x: 0, y: 0, width: 30, height: 30 };

	expect(without(rect, [{ x: 30, y: 0, width: 5, height: 5 }])).toEqual([rect]);
	expect(without(rect, [rect])).toEqual([]);
	expect(without(rect, [{ x: 10, y: 10, width: 10, height: 10 }])).toEqual([
		{ x: 0, y: 0, width: 30, height: 10 },
		{ x: 0, y: 20, width: 30, height: 10 },
		{ x: 0, y: 10, width: 10, height: 10 },
		{ x: 20, y: 10, width: 10, height: 10 }
	]);
	const corners = [
		{ x: -5, y: -5, width: 30, height: 30 },
		{ x: 5, y: 5, width: 30, height: 30 }
	];
	expect(without(rect, corners)).toEqual([
		{ x: 0, y: 25, width: 5, height: 5 },
		{ x: 25, y: 0, width: 5, height: 5 }
	]);
});

it('takes whole pixels that have all of a rectangle in them', () => {
	expect(outwards({ x: -1.5, y: 2.5, width: 3, height: 3 })).toEqual({
		x: -2,
		y: 2,
		width: 4,
		height: 4
	});
});

it('puts a box around rectangles, on a grid', () => {
	const rects = [
		{ x: 70, y: 10, width: 20, height: 30 },
		{ x: 200, y: 64, width: 56, height: 1 }
	];

	expect(boxAround(rects, 64)).toEqual({ x: 64, y: 0, width: 192, height: 128 });
	expect(boxAround([], 64)).toEqual({ x: 0, y: 0, width: 0, height: 0 });
});
