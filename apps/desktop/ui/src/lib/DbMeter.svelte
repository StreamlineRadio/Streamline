<script lang="ts">
	const FLOOR_DB = -60;
	const CLIPPING_DB = -0.1;

	type Levels = readonly [left: number, right: number];

	let { peak, rmsLevels }: { peak: Levels; rmsLevels: Levels } = $props();

	const toDb = (linear: number) =>
		linear > 0 ? Math.max(FLOOR_DB, 20 * Math.log10(linear)) : FLOOR_DB;
	const toPercent = (linear: number) =>
		Math.min(100, ((toDb(linear) - FLOOR_DB) / -FLOOR_DB) * 100);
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
					toDb(peak[channel]) < CLIPPING_DB ? 'bg-primary-300' : 'peak-clipping'
				]}
				style="bottom: calc({toPercent(peak[channel])}% - 1px)"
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
