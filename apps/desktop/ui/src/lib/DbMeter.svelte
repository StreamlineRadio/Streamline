<script lang="ts">
	import { onMount } from 'svelte';

	const FLOOR_DB = -60;
	const CLIPPING_DB = -0.1;
	const PEAK_HOLD_MS = 2000;
	const PEAK_DECAY_DB_PER_SECOND = 10;

	type Levels = readonly [left: number, right: number];

	let { peak, rmsLevels }: { peak: Levels; rmsLevels: Levels } = $props();

	/** The marker of each channel: the highest level of its bar, held, then falling. In dB. */
	let heldDb = $state([FLOOR_DB, FLOOR_DB]);
	let isClipping = $state([false, false]);

	const toDb = (linear: number) =>
		linear > 0 ? Math.max(FLOOR_DB, 20 * Math.log10(linear)) : FLOOR_DB;
	const dbToPercent = (db: number) => Math.min(100, ((db - FLOOR_DB) / -FLOOR_DB) * 100);
	const toPercent = (linear: number) => dbToPercent(toDb(linear));

	onMount(() => {
		const heldAt = [0, 0];
		const clippedAt = [-Infinity, -Infinity];
		let previousFrame: number | null = null;
		let animationFrameId = 0;

		const frame = (now: number) => {
			const elapsedSeconds = previousFrame === null ? 0 : (now - previousFrame) / 1000;
			previousFrame = now;
			for (const channel of [0, 1]) {
				const barDb = toDb(rmsLevels[channel]);
				if (barDb >= heldDb[channel]) {
					heldDb[channel] = barDb;
					heldAt[channel] = now;
				} else if (now - heldAt[channel] > PEAK_HOLD_MS) {
					heldDb[channel] = Math.max(
						FLOOR_DB,
						heldDb[channel] - PEAK_DECAY_DB_PER_SECOND * elapsedSeconds
					);
				}
				if (toDb(peak[channel]) >= CLIPPING_DB) clippedAt[channel] = now;
				isClipping[channel] = now - clippedAt[channel] <= PEAK_HOLD_MS;
			}
			animationFrameId = requestAnimationFrame(frame);
		};
		animationFrameId = requestAnimationFrame(frame);
		return () => cancelAnimationFrame(animationFrameId);
	});
</script>

<div class="flex h-full w-full gap-px">
	{#each [0, 1] as channel (channel)}
		<div class="relative h-full flex-1 overflow-hidden rounded-sm" data-channel={channel}>
			<div class="absolute inset-0 bg-primary-800"></div>
			<div
				class="meter-fill absolute inset-0"
				style="clip-path: inset({100 - toPercent(rmsLevels[channel])}% 0 0 0)"
			></div>
			<div class="meter-segments pointer-events-none absolute inset-0"></div>
			<div
				class={[
					'meter-peak absolute right-0 left-0 h-0.5 rounded-sm',
					isClipping[channel] ? 'peak-clipping' : 'bg-primary-300'
				]}
				style="bottom: calc({dbToPercent(heldDb[channel])}% - 1px)"
			></div>
		</div>
	{/each}
</div>

<style>
	.meter-fill {
		background: linear-gradient(
			to top,
			var(--color-success-600) 0%,
			var(--color-success-400) 62%,
			var(--color-warning-500) 80%,
			var(--color-danger-500) 94%
		);
	}

	.meter-segments {
		background-image: repeating-linear-gradient(
			to bottom,
			transparent 0px,
			transparent 3px,
			var(--color-primary-950) 3px,
			var(--color-primary-950) 4px
		);
	}

	.peak-clipping {
		background: var(--color-danger-400);
		box-shadow: 0 0 4px var(--color-danger-500);
	}
</style>
