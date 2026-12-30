import { render } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import MasterLevel from './MasterLevel.svelte';

const HALF_SCALE = 10 ** (-30 / 20);

const fillPercents = (container: HTMLElement) =>
	[...container.querySelectorAll<HTMLElement>('[data-channel] .level-fill')].map((fill) => {
		const hidden = /inset\(0(?:px)? ([\d.]+)% 0(?:px)? 0(?:px)?\)/.exec(
			fill.getAttribute('style') ?? ''
		);
		if (!hidden) throw new Error(`no inset in "${fill.getAttribute('style')}"`);
		return 100 - parseFloat(hidden[1]);
	});

const markerPercents = (container: HTMLElement) =>
	[...container.querySelectorAll<HTMLElement>('[data-channel] .level-peak')].map((marker) => {
		const left = [...(marker.getAttribute('style') ?? '').matchAll(/([\d.]+)%/g)].at(-1);
		if (!left) throw new Error(`no place in "${marker.getAttribute('style')}"`);
		return parseFloat(left[1]);
	});

describe('MasterLevel', () => {
	afterEach(() => {
		vi.useRealTimers();
		vi.restoreAllMocks();
	});

	it('draws a bar for the left and one for the right channel', () => {
		const { container } = render(MasterLevel, { levels: [0, 0] });

		expect(container.querySelectorAll('[data-channel]')).toHaveLength(2);
	});

	it('fills each bar to its channel on a scale from -60 to 0 dBFS', () => {
		const { container } = render(MasterLevel, { levels: [HALF_SCALE, 1] });

		const [left, right] = fillPercents(container);
		expect(left).toBeCloseTo(50);
		expect(right).toBeCloseTo(100);
	});

	it('shows silence, and anything below -60 dBFS, as an empty bar', () => {
		const { container } = render(MasterLevel, { levels: [0, 0.0001] });

		expect(fillPercents(container)).toEqual([0, 0]);
	});

	it('stops the bar at the end for a level above 0 dBFS', () => {
		const { container } = render(MasterLevel, { levels: [4, 1] });

		expect(fillPercents(container)).toEqual([100, 100]);
	});

	it('follows the levels it is given', async () => {
		const { container, rerender } = render(MasterLevel, { levels: [0, 0] });

		await rerender({ levels: [1, HALF_SCALE] });

		const [left, right] = fillPercents(container);
		expect(left).toBeCloseTo(100);
		expect(right).toBeCloseTo(50);
	});

	it('is a meter named Master level, with the louder channel in whole dB as its value', () => {
		const { getByRole } = render(MasterLevel, { levels: [HALF_SCALE, 0.5] });

		const meter = getByRole('meter', { name: 'Master level' });
		expect(meter).toHaveAttribute('aria-valuemin', '-60');
		expect(meter).toHaveAttribute('aria-valuemax', '0');
		expect(meter).toHaveAttribute('aria-valuenow', '-6');
		expect(meter).toHaveAttribute('aria-valuetext', '-6 dB');
	});

	it('is named by the caller when it is not the master level of the status bar', () => {
		const { getByRole } = render(MasterLevel, { levels: [0.5, 0.5], label: 'Input level' });

		expect(getByRole('meter', { name: 'Input level' })).toHaveAttribute('aria-valuenow', '-6');
	});

	it('reads -60 dB for silence', () => {
		const { getByRole } = render(MasterLevel, { levels: [0, 0] });

		expect(getByRole('meter')).toHaveAttribute('aria-valuenow', '-60');
	});

	it('draws only when it gets new levels, with no animation loop of its own', async () => {
		const animationFrame = vi.spyOn(globalThis, 'requestAnimationFrame');
		const { rerender } = render(MasterLevel, { levels: [0, 0], holdsPeak: true });

		await rerender({ levels: [0.5, 0.5] });

		expect(animationFrame).not.toHaveBeenCalled();
	});

	it('marks no highest level, and runs no timer, unless the caller asks for it', async () => {
		vi.useFakeTimers();
		const { container, rerender } = render(MasterLevel, { levels: [1, 1] });
		await rerender({ levels: [0, 0] });

		expect(container.querySelector('.level-peak')).toBeNull();
		expect(vi.getTimerCount()).toBe(0);
	});

	it('marks the highest level of each channel, which falls after two seconds without new levels', async () => {
		vi.useFakeTimers();
		const { container, rerender } = render(MasterLevel, {
			levels: [HALF_SCALE, 1],
			holdsPeak: true
		});
		await rerender({ levels: [0, HALF_SCALE] });

		expect(fillPercents(container)[0]).toBe(0);
		await vi.advanceTimersByTimeAsync(1900);
		expect(markerPercents(container)[0]).toBeCloseTo(50);
		expect(markerPercents(container)[1]).toBeCloseTo(100);

		await vi.advanceTimersByTimeAsync(1100);
		const [left, right] = markerPercents(container);
		expect(left).toBeGreaterThan(30);
		expect(left).toBeLessThan(36);
		expect(right).toBeGreaterThan(80);
		expect(right).toBeLessThan(86);
	});

	it('runs no timer once the markers are down on the bars, and hides that of an empty bar', async () => {
		vi.useFakeTimers();
		const { container, rerender } = render(MasterLevel, { levels: [1, 1], holdsPeak: true });
		await rerender({ levels: [0, HALF_SCALE] });

		await vi.advanceTimersByTimeAsync(10_000);

		const [left, right] = container.querySelectorAll('.level-peak');
		expect(left).toHaveClass('invisible');
		expect(right).not.toHaveClass('invisible');
		expect(markerPercents(container)[1]).toBeCloseTo(50);
		expect(vi.getTimerCount()).toBe(0);
	});

	it('keeps its size whatever the levels are', () => {
		const { getByRole } = render(MasterLevel, { levels: [1, 1] });

		expect(getByRole('meter')).toHaveClass('h-2', 'w-24');
	});
});
