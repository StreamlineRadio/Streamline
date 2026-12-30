import { toDb } from '@streamline/components/internal';
import { describe, expect, it } from 'vitest';
import type { Theme } from '../lib/theme';
import type { Rect } from '../windows/geometry';
import { drawMeter } from './draw-meter';
import { FakeContext } from './fake-canvas';

const theme: Theme = {
	'--color-primary-800': 'track',
	'--color-primary-950': 'line',
	'--color-primary-300': 'marker',
	'--color-danger-400': 'clipping',
	'--color-success-600': 'green'
};
const HALF = 10 ** -1.5;
const picture = (linear: number, isClipping = false) => ({
	barDb: toDb(linear),
	heldDb: toDb(linear),
	isClipping
});

function draw(box: Rect, channels = [picture(HALF), picture(1)], shown = box) {
	const context = new FakeContext();
	drawMeter(context as unknown as CanvasRenderingContext2D, { box, shown }, channels, theme);
	const bars = context.fills.filter(({ color }) => typeof color === 'object');
	return { context, bars };
}

describe('drawMeter', () => {
	it('goes up in a high box, with a bar for the left and the right', () => {
		const { context, bars } = draw({ x: 10, y: 20, width: 11, height: 60 });

		expect(context.filledWith('track').map(({ box }) => box)).toEqual([
			[10, 20, 5, 60],
			[16, 20, 5, 60]
		]);
		expect(bars.map(({ box }) => box.map(Math.round))).toEqual([
			[10, 50, 5, 30],
			[16, 20, 5, 60]
		]);
		expect(bars[0].color).toMatchObject({ line: [0, 80, 0, 20] });
		expect(context.filledWith('marker').map(({ box }) => box.map(Math.round))).toEqual([
			[10, 49, 5, 2],
			[16, 19, 5, 2]
		]);
		const lines = context.filledWith('line').map(({ box }) => box);
		expect(lines).toHaveLength(2 * 15);
		expect(lines[0]).toEqual([10, 23, 5, 1]);
	});

	it('goes to the right in a wide box', () => {
		const { context, bars } = draw({ x: 10, y: 20, width: 60, height: 11 });

		expect(bars.map(({ box }) => box.map(Math.round))).toEqual([
			[10, 20, 30, 5],
			[10, 26, 60, 5]
		]);
		expect(bars[0].color).toMatchObject({ line: [10, 0, 70, 0] });
		expect(context.filledWith('line')[0].box).toEqual([13, 20, 1, 5]);
	});

	it('has a marker in another colour while it clips', () => {
		const { context } = draw({ x: 0, y: 0, width: 11, height: 60 }, [picture(1, true), picture(1)]);

		expect(context.filledWith('clipping')).toHaveLength(1);
		expect(context.filledWith('marker')).toHaveLength(1);
	});

	it('draws only the part that shows, however large the meter is', () => {
		const box = { x: 0, y: -5e8, width: 11, height: 1e9 };
		const shown = { x: 0, y: 40, width: 11, height: 40 };

		const { context } = draw(box, undefined, shown);

		expect(context.clips).toContainEqual([0, 40, 11, 40]);
		expect(context.filledWith('line').length).toBeLessThanOrEqual(2 * 11);
	});

	it('comes to an end where the numbers are too large to count the lines', () => {
		const box = { x: 0, y: -1e17, width: 10, height: 1e18 };

		const { context } = draw(box, undefined, { x: 0, y: 40, width: 10, height: 40 });

		expect(context.filledWith('line').length).toBeLessThanOrEqual(2 * 11);
	});
});
