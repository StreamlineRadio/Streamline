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

	/** Where each of `count` Decks goes that are added one after another. */
	function added(count: number, taken: Rect[], viewport = VIEWPORT) {
		const windows = [...taken];
		return Array.from({ length: count }, () => {
			const spot = freeSpot(DECK, windows, viewport);
			windows.push({ ...spot, ...DECK });
			return spot;
		});
	}

	/** The middle of the workspace, and a title bar further down and to the right for each step. */
	const fromMiddle = (step: number) => ({ x: 260 + step * 33, y: 216 + step * 33 });

	it('is a title bar down and right of the new window that already is in the middle', () => {
		expect(added(2, FIRST_RUN)).toEqual([fromMiddle(0), fromMiddle(1)]);
	});

	it('goes on like that up to the edge, and then starts from the middle again', () => {
		const spots = added(16, FIRST_RUN);

		const round = [0, 1, 2, 3, 4, 5, 6].map(fromMiddle);
		expect(spots).toEqual([...round, ...round, fromMiddle(0), fromMiddle(1)]);
		for (const { x, y } of spots) {
			expect(x + DECK.width).toBeLessThanOrEqual(VIEWPORT.width);
			expect(y + DECK.height).toBeLessThanOrEqual(VIEWPORT.height);
		}
	});

	it('reaches the edge itself when there is exactly room for it', () => {
		const viewport = { width: 546, height: 274 };

		expect(added(4, [rect(0, 0, 546, 274)], viewport)).toEqual([
			{ x: 33, y: 33 },
			{ x: 66, y: 66 },
			{ x: 33, y: 33 },
			{ x: 66, y: 66 }
		]);
	});

	it('stays in the middle of a workspace that is hardly larger than the window', () => {
		const middle = { x: 10, y: 11 };

		expect(added(3, [], { width: 500, height: 230 })).toEqual([{ x: 0, y: 0 }, middle, middle]);
	});

	it('is moved off a window of another size that is less than a title bar from the middle', () => {
		const deck = rect(260, 216, 480, 208);

		expect(freeSpot({ width: 480, height: 200 }, [...FIRST_RUN, deck], VIEWPORT)).toEqual({
			x: 293,
			y: 253
		});
	});

	it('leaves the title bar of the new window before it free, also when the sizes differ', () => {
		const windows = [...FIRST_RUN];
		const sizes = [
			DECK,
			{ width: 480, height: 168 },
			{ width: 480, height: 200 },
			{ width: 472, height: 208 }
		];

		const spots = sizes.map((size) => {
			const spot = freeSpot(size, windows, VIEWPORT);
			windows.push({ ...spot, ...size });
			return spot;
		});

		for (const [index, spot] of spots.slice(1).entries()) {
			expect(spot.y).toBeGreaterThanOrEqual(spots[index].y + 33);
			expect(spot.x).toBeGreaterThan(spots[index].x);
		}
	});

	it('is the middle again when the new window there has been moved away or closed', () => {
		const [, second] = added(2, FIRST_RUN);
		const movedAway = rect(260, 250, 480, 208);

		for (const taken of [[{ ...second, ...DECK }], [{ ...second, ...DECK }, movedAway]]) {
			expect(freeSpot(DECK, [...FIRST_RUN, ...taken], VIEWPORT)).toEqual(fromMiddle(0));
		}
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
