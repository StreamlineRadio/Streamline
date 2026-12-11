import { render } from '@testing-library/svelte';
import { describe, expect, it } from 'vitest';
import DbMeter from './DbMeter.svelte';

const HALF_SCALE = 10 ** (-30 / 20);

function bars(container: HTMLElement) {
	return [...container.querySelectorAll<HTMLElement>('[data-channel]')].map((bar) => ({
		fill: bar.querySelector<HTMLElement>('.meter-fill')!,
		peak: bar.querySelector<HTMLElement>('.meter-peak')!
	}));
}

function percentOf(style: string | null, pattern: RegExp) {
	const match = pattern.exec(style ?? '');
	if (!match) throw new Error(`no ${pattern} in "${style}"`);
	return parseFloat(match[1]);
}

const fillPercent = (fill: HTMLElement) =>
	100 - percentOf(fill.getAttribute('style'), /inset\(([\d.]+)%/);
const peakPercent = (peak: HTMLElement) => percentOf(peak.getAttribute('style'), /calc\(([\d.]+)%/);

describe('DbMeter', () => {
	it('draws a bar for the left and one for the right channel', () => {
		const { container } = render(DbMeter, { peak: [0, 0], rmsLevels: [0, 0] });

		expect(bars(container)).toHaveLength(2);
	});

	it('fills each channel to its own RMS on a scale from -60 to 0 dBFS', () => {
		const { container } = render(DbMeter, { peak: [1, 1], rmsLevels: [HALF_SCALE, 1] });

		const [left, right] = bars(container);
		expect(fillPercent(left.fill)).toBeCloseTo(50);
		expect(fillPercent(right.fill)).toBeCloseTo(100);
	});

	it('shows silence and anything below -60 dBFS as an empty bar', () => {
		const { container } = render(DbMeter, { peak: [0, 0.0001], rmsLevels: [0, 0.0001] });

		const [silent, faint] = bars(container);
		expect(fillPercent(silent.fill)).toBe(0);
		expect(peakPercent(silent.peak)).toBe(0);
		expect(fillPercent(faint.fill)).toBe(0);
	});

	it('puts the peak marker at the peak of its own channel', () => {
		const { container } = render(DbMeter, { peak: [HALF_SCALE, 1], rmsLevels: [0, 0] });

		const [left, right] = bars(container);
		expect(peakPercent(left.peak)).toBeCloseTo(50);
		expect(peakPercent(right.peak)).toBeCloseTo(100);
	});

	it('marks a channel that reaches 0 dBFS as clipping', () => {
		const { container } = render(DbMeter, { peak: [0.5, 1], rmsLevels: [0.5, 0.5] });

		const [quiet, clipping] = bars(container);
		expect(quiet.peak).not.toHaveClass('peak-clipping');
		expect(clipping.peak).toHaveClass('peak-clipping');
	});

	it('keeps the marker of a peak above 0 dBFS inside the bar, marked as clipping', () => {
		const { container } = render(DbMeter, {
			peak: [1.1, Number.MAX_VALUE],
			rmsLevels: [1.1, Number.MAX_VALUE]
		});

		for (const { fill, peak } of bars(container)) {
			expect(peakPercent(peak)).toBe(100);
			expect(fillPercent(fill)).toBe(100);
			expect(peak).toHaveClass('peak-clipping');
		}
	});

	it('follows new values without any analysis of its own', async () => {
		const { container, rerender } = render(DbMeter, { peak: [0, 0], rmsLevels: [0, 0] });

		await rerender({ peak: [1, 1], rmsLevels: [HALF_SCALE, HALF_SCALE] });

		expect(fillPercent(bars(container)[1].fill)).toBeCloseTo(50);
	});
});
