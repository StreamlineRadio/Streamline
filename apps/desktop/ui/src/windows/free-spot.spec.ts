import { describe, expect, it } from 'vitest';
import { freeSpot } from './free-spot';
import type { Rect } from './geometry';

const VIEWPORT = { width: 1000, height: 640 };
const DECK = { width: 480, height: 208 };

const rect = (x: number, y: number, width: number, height: number): Rect => ({
	x,
	y,
	width,
	height
});

/** The Deck, the Library, the Local Output and the Encoders of the first run. */
const FIRST_RUN = [
	rect(16, 16, 480, 208),
	rect(512, 16, 472, 608),
	rect(16, 240, 480, 168),
	rect(16, 424, 480, 200)
];

describe('the spot of a new window', () => {
	it('is the top left corner of an empty workspace, with some space around it', () => {
		expect(freeSpot(DECK, [], VIEWPORT)).toEqual({ x: 16, y: 16 });
	});

	it('is beside the other window while there is room, and else below it', () => {
		const taken = [rect(16, 16, 480, 208)];

		expect(freeSpot({ width: 472, height: 208 }, taken, VIEWPORT)).toEqual({ x: 512, y: 16 });
		expect(freeSpot({ width: 600, height: 208 }, taken, VIEWPORT)).toEqual({ x: 16, y: 240 });
	});

	it('is the hole that a window left, where it fits', () => {
		const [deck, library, , encoders] = FIRST_RUN;

		expect(freeSpot({ width: 480, height: 168 }, [deck, library, encoders], VIEWPORT)).toEqual({
			x: 16,
			y: 240
		});
	});

	it('is right against the other windows when it only fits that way', () => {
		const taken = [rect(0, 0, 520, 640), rect(520, 208, 480, 432)];

		expect(freeSpot(DECK, taken, VIEWPORT)).toEqual({ x: 520, y: 0 });
	});

	it('keeps clear of the edges and of a window that sticks out of the workspace', () => {
		const taken = [rect(-300, 16, 480, 208)];

		expect(freeSpot(DECK, taken, VIEWPORT)).toEqual({ x: 196, y: 16 });
	});

	it('has whole pixels next to a window that was dragged to half ones', () => {
		expect(freeSpot(DECK, [rect(10.4, 16, 400.3, 208)], VIEWPORT)).toEqual({ x: 427, y: 16 });
	});

	it('is the middle when there is no room anywhere', () => {
		expect(freeSpot(DECK, FIRST_RUN, VIEWPORT)).toEqual({ x: 260, y: 216 });
	});

	it('leaves the title bar in reach when the window is larger than the workspace', () => {
		expect(freeSpot({ width: 1200, height: 900 }, [], VIEWPORT)).toEqual({ x: 0, y: 0 });
	});

	it('does not depend on the order of the windows', () => {
		const taken = [rect(16, 16, 200, 150), rect(300, 16, 200, 150), rect(16, 200, 300, 150)];
		const spot = freeSpot(DECK, taken, VIEWPORT);

		expect(freeSpot(DECK, [...taken].reverse(), VIEWPORT)).toEqual(spot);
		expect(spot).toEqual({ x: 332, y: 182 });
	});
});
