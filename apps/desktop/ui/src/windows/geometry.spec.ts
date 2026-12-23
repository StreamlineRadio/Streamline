import { describe, expect, it } from 'vitest';
import { isReachable, moveInside, TITLE_BAR_HEIGHT } from './geometry';

const viewport = { width: 1000, height: 600 };

describe('isReachable', () => {
	it('is true for a window that is inside the viewport', () => {
		expect(isReachable({ x: 100, y: 50, width: 300, height: 200 }, viewport)).toBe(true);
	});

	it('is true for a window that sticks out, as long as its title bar can be taken hold of', () => {
		expect(isReachable({ x: 900, y: 500, width: 300, height: 200 }, viewport)).toBe(true);
		expect(isReachable({ x: -250, y: 50, width: 300, height: 200 }, viewport)).toBe(true);
		expect(isReachable({ x: 100, y: 580, width: 300, height: 200 }, viewport)).toBe(true);
		expect(isReachable({ x: 100, y: -16, width: 300, height: 200 }, viewport)).toBe(true);
	});

	it('is false for a window right of the viewport, with no title bar showing', () => {
		expect(isReachable({ x: 1000, y: 50, width: 300, height: 200 }, viewport)).toBe(false);
	});

	it('is false for a window left of the viewport, with no title bar showing', () => {
		expect(isReachable({ x: -300, y: 50, width: 300, height: 200 }, viewport)).toBe(false);
	});

	it('is false for a window under the viewport, with no title bar showing', () => {
		expect(isReachable({ x: 100, y: 600, width: 300, height: 200 }, viewport)).toBe(false);
	});

	it('is false for a window above the viewport, with no title bar showing', () => {
		expect(isReachable({ x: 100, y: -TITLE_BAR_HEIGHT, width: 300, height: 200 }, viewport)).toBe(
			false
		);
	});

	it('is false for a window of which only a sliver of the title bar shows', () => {
		expect(isReachable({ x: 995, y: 50, width: 300, height: 200 }, viewport)).toBe(false);
		expect(isReachable({ x: 100, y: 595, width: 300, height: 200 }, viewport)).toBe(false);
		expect(isReachable({ x: 100, y: -27, width: 300, height: 200 }, viewport)).toBe(false);
	});

	it('is true for a window that is larger than the viewport but has its title bar showing', () => {
		expect(isReachable({ x: 0, y: 0, width: 1400, height: 900 }, viewport)).toBe(true);
	});
});

describe('moveInside', () => {
	it('leaves a window that is inside the viewport as it is', () => {
		const rect = { x: 100, y: 50, width: 300, height: 200 };

		expect(moveInside(rect, viewport)).toEqual(rect);
	});

	it('pulls a window back from the right and bottom edge', () => {
		const rect = { x: 900, y: 550, width: 300, height: 200 };

		expect(moveInside(rect, viewport)).toEqual({ x: 700, y: 400, width: 300, height: 200 });
	});

	it('pulls a window back from the left and top edge', () => {
		const rect = { x: -50, y: -20, width: 300, height: 200 };

		expect(moveInside(rect, viewport)).toEqual({ x: 0, y: 0, width: 300, height: 200 });
	});

	it('moves a window from far outside to the nearest place inside', () => {
		const rect = { x: 5000, y: -4000, width: 300, height: 200 };

		expect(moveInside(rect, viewport)).toEqual({ x: 700, y: 0, width: 300, height: 200 });
	});

	it('keeps a window that exactly fills the viewport', () => {
		const rect = { x: 0, y: 0, width: 1000, height: 600 };

		expect(moveInside(rect, viewport)).toEqual(rect);
	});

	it('never changes the size, also of a window that is larger than the viewport', () => {
		const rect = { x: 40, y: 30, width: 1400, height: 900 };

		expect(moveInside(rect, viewport)).toEqual({ x: 0, y: 0, width: 1400, height: 900 });
	});
});
