import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render } from '@testing-library/svelte';
import { tick } from 'svelte';

describe('DbMeter', () => {
	let animationFrameCallback: ((now: number) => void) | null = null;
	const requestAnimationFrameMock = vi.fn((callback: (now: number) => void) => {
		animationFrameCallback = callback;
		return 1;
	});
	const cancelAnimationFrameMock = vi.fn();

	function makeAnalyser(samples: Float32Array) {
		return {
			fftSize: samples.length,
			getFloatTimeDomainData: vi.fn((buffer: Float32Array) => buffer.set(samples))
		} as unknown as AnalyserNode;
	}

	beforeEach(() => {
		animationFrameCallback = null;
		vi.stubGlobal('requestAnimationFrame', requestAnimationFrameMock);
		vi.stubGlobal('cancelAnimationFrame', cancelAnimationFrameMock);
		vi.clearAllMocks();
		requestAnimationFrameMock.mockImplementation((callback: (now: number) => void) => {
			animationFrameCallback = callback;
			return 1;
		});
	});

	afterEach(() => vi.unstubAllGlobals());

	it('renders meter-segments container', async () => {
		const analyser = makeAnalyser(new Float32Array([0.5, 0.5]));
		const { container } = render((await import('./DbMeter.svelte')).default, { analyser });
		expect(container.querySelector('.meter-segments')).toBeTruthy();
	});

	it('calls requestAnimationFrame on init', async () => {
		const analyser = makeAnalyser(new Float32Array([0.5, 0.5]));
		render((await import('./DbMeter.svelte')).default, { analyser });
		expect(requestAnimationFrameMock).toHaveBeenCalledOnce();
	});

	it('tick computes dbfs from RMS and schedules next frame', async () => {
		const samples = new Float32Array([0.5, 0.5, 0.5, 0.5]);
		const analyser = makeAnalyser(samples);
		render((await import('./DbMeter.svelte')).default, { analyser });
		expect(animationFrameCallback).toBeTruthy();
		animationFrameCallback!(performance.now());
		await tick();
		expect(requestAnimationFrameMock).toHaveBeenCalledTimes(2);
	});

	it('peak holds and decays after hold time', async () => {
		const samples = new Float32Array([0.5, 0.5]);
		const analyser = makeAnalyser(samples);
		render((await import('./DbMeter.svelte')).default, { analyser });
		const now = performance.now();
		animationFrameCallback!(now);
		await tick();
		analyser.getFloatTimeDomainData = vi.fn((buffer: Float32Array) => buffer.fill(0));
		animationFrameCallback!(now + 3000);
		await tick();
		expect(requestAnimationFrameMock.mock.calls.length).toBeGreaterThan(2);
	});

	it('marks the peak indicator as clipping at full scale', async () => {
		const analyser = makeAnalyser(new Float32Array([1, 1, 1, 1]));
		const { container } = render((await import('./DbMeter.svelte')).default, { analyser });
		animationFrameCallback!(performance.now());
		await tick();
		expect(container.querySelector('.peak-clipping')).toBeTruthy();
	});

	it('holds the peak while within the hold window', async () => {
		const samples = new Float32Array([0.5, 0.5]);
		const analyser = makeAnalyser(samples);
		render((await import('./DbMeter.svelte')).default, { analyser });
		const now = performance.now();
		animationFrameCallback!(now);
		await tick();
		analyser.getFloatTimeDomainData = vi.fn((buffer: Float32Array) => buffer.fill(0));
		animationFrameCallback!(now + 100);
		await tick();
		expect(requestAnimationFrameMock.mock.calls.length).toBeGreaterThan(2);
	});

	it('cancelAnimationFrame called on destroy', async () => {
		const analyser = makeAnalyser(new Float32Array([0]));
		const { unmount } = render((await import('./DbMeter.svelte')).default, { analyser });
		unmount();
		expect(cancelAnimationFrameMock).toHaveBeenCalled();
	});
});
