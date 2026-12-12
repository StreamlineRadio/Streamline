import { describe, expect, it } from 'vitest';
import { fitInside } from './geometry';

const viewport = { width: 1000, height: 600 };

describe('fitInside', () => {
	it('leaves a window that is inside the viewport as it is', () => {
		const rect = { x: 100, y: 50, width: 300, height: 200 };

		expect(fitInside(rect, viewport)).toEqual(rect);
	});

	it('pulls a window back from the right and bottom edge', () => {
		const rect = { x: 900, y: 550, width: 300, height: 200 };

		expect(fitInside(rect, viewport)).toEqual({ x: 700, y: 400, width: 300, height: 200 });
	});

	it('pulls a window back from the left and top edge', () => {
		const rect = { x: -50, y: -20, width: 300, height: 200 };

		expect(fitInside(rect, viewport)).toEqual({ x: 0, y: 0, width: 300, height: 200 });
	});

	it('keeps a window that exactly fills the viewport', () => {
		const rect = { x: 0, y: 0, width: 1000, height: 600 };

		expect(fitInside(rect, viewport)).toEqual(rect);
	});

	it('shrinks a window that is larger than the viewport', () => {
		const rect = { x: 40, y: 30, width: 1400, height: 900 };

		expect(fitInside(rect, viewport)).toEqual({ x: 0, y: 0, width: 1000, height: 600 });
	});
});
