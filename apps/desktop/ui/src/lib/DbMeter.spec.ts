import { render } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import DbMeter from './DbMeter.svelte';

const HALF_SCALE = 10 ** (-30 / 20);
const FRAME_MS = 16;
const HOLD_MS = 2000;

async function pass(milliseconds: number) {
	await vi.advanceTimersByTimeAsync(milliseconds);
	await tick();
}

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
	beforeEach(() => {
		vi.useFakeTimers();
	});

	afterEach(() => {
		vi.useRealTimers();
	});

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

	it('puts the marker at the level of the bar of its own channel, not at the sample peak', async () => {
		const { container } = render(DbMeter, { peak: [1, 1], rmsLevels: [HALF_SCALE, 1] });
		await pass(FRAME_MS);

		const [left, right] = bars(container);
		expect(peakPercent(left.peak)).toBeCloseTo(50);
		expect(peakPercent(right.peak)).toBeCloseTo(100);
	});

	it('holds the marker at the highest level of the bar for 2 seconds, then lets it fall 10 dB a second', async () => {
		const { container, rerender } = render(DbMeter, { peak: [1, 1], rmsLevels: [HALF_SCALE, 0] });
		await pass(FRAME_MS);
		await rerender({ peak: [0, 0], rmsLevels: [0, 0] });

		await pass(HOLD_MS - FRAME_MS * 2);
		const [held] = bars(container);
		expect(peakPercent(held.peak)).toBeCloseTo(50);
		expect(fillPercent(held.fill)).toBe(0);

		await pass(1000 + FRAME_MS * 2);
		const fallen = peakPercent(bars(container)[0].peak);
		expect(fallen).toBeGreaterThan(32);
		expect(fallen).toBeLessThan(35);
	});

	it('moves the marker up with the bar at once, and keeps it at the new top', async () => {
		const { container, rerender } = render(DbMeter, { peak: [0, 0], rmsLevels: [HALF_SCALE, 0] });
		await pass(FRAME_MS);

		await rerender({ peak: [0, 0], rmsLevels: [1, 0] });
		await pass(FRAME_MS);
		expect(peakPercent(bars(container)[0].peak)).toBeCloseTo(100);

		await rerender({ peak: [0, 0], rmsLevels: [HALF_SCALE, 0] });
		await pass(HOLD_MS / 2);
		expect(peakPercent(bars(container)[0].peak)).toBeCloseTo(100);
	});

	it('lets the marker fall down to an empty bar and no further', async () => {
		const { container, rerender } = render(DbMeter, { peak: [0, 0], rmsLevels: [HALF_SCALE, 0] });
		await pass(FRAME_MS);
		await rerender({ peak: [0, 0], rmsLevels: [0, 0] });

		await pass(HOLD_MS + 10_000);

		expect(peakPercent(bars(container)[0].peak)).toBe(0);
	});

	it('marks the marker of a channel whose sample peak reaches 0 dBFS as clipping', async () => {
		const { container } = render(DbMeter, { peak: [0.5, 1], rmsLevels: [0.5, 0.5] });
		await pass(FRAME_MS);

		const [quiet, clipping] = bars(container);
		expect(quiet.peak).not.toHaveClass('peak-clipping');
		expect(clipping.peak).toHaveClass('peak-clipping');
	});

	it('keeps the clipping mark as long as it holds the marker, then clears it', async () => {
		const { container, rerender } = render(DbMeter, { peak: [1, 0], rmsLevels: [0.5, 0] });
		await pass(FRAME_MS);
		await rerender({ peak: [0.5, 0], rmsLevels: [0.5, 0] });

		await pass(HOLD_MS - FRAME_MS * 2);
		expect(bars(container)[0].peak).toHaveClass('peak-clipping');

		await pass(FRAME_MS * 4);
		expect(bars(container)[0].peak).not.toHaveClass('peak-clipping');
	});

	it('keeps the marker of a peak above 0 dBFS inside the bar, marked as clipping', async () => {
		const { container } = render(DbMeter, {
			peak: [1.1, Number.MAX_VALUE],
			rmsLevels: [1.1, Number.MAX_VALUE]
		});
		await pass(FRAME_MS);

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
