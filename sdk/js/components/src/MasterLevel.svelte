<script lang="ts">
	import { m } from './paraglide/messages.js';
	import { FLOOR_DB, PeakHold, shareOf, toDb } from './peak-hold';

	/** 30 times a second, as often as new levels come at most. */
	const FALL_INTERVAL_MS = 1000 / 30;

	let {
		levels,
		label = m.status_bar_master_level(),
		holdsPeak = false
	}: {
		/** The level of each channel, linear: 0 is silence and 1 is full scale. */
		levels: readonly [left: number, right: number];
		/** The name a screen reader gives it. */
		label?: string;
		/** Marks the highest level of each channel for a while. */
		holdsPeak?: boolean;
	} = $props();

	const toPercent = (decibels: number) => shareOf(decibels) * 100;
	const channelDb = $derived(levels.map(toDb));
	const loudestDb = $derived(Math.min(0, Math.round(Math.max(...channelDb))));

	const holds = [new PeakHold(), new PeakHold()];
	/** The marker of each channel. */
	let heldDb = $state.raw([FLOOR_DB, FLOOR_DB]);

	$effect(() => {
		if (!holdsPeak) return;
		let fallTimer: ReturnType<typeof setTimeout> | undefined;
		const next = () => {
			const now = performance.now();
			const pictures = holds.map((hold, channel) => hold.next(now, levels[channel]));
			heldDb = pictures.map((picture) => picture.heldDb);
			// Without sound no new levels come, and the marker still has to fall.
			const isAboveBar = pictures.some((picture) => picture.heldDb > picture.barDb);
			if (isAboveBar) fallTimer = setTimeout(next, FALL_INTERVAL_MS);
		};
		next();
		return () => clearTimeout(fallTimer);
	});
</script>

<div
	role="meter"
	aria-label={label}
	aria-valuemin={FLOOR_DB}
	aria-valuemax={0}
	aria-valuenow={loudestDb}
	aria-valuetext={m.status_bar_level_db({ decibels: loudestDb })}
	class="flex h-2 w-24 flex-col gap-px"
>
	{#each channelDb as decibels, channel (channel)}
		{@const heldPercent = toPercent(heldDb[channel])}
		<div class="relative flex-1 overflow-hidden rounded-sm bg-primary-800" data-channel={channel}>
			<div
				class="level-fill absolute inset-0"
				style="clip-path: inset(0 {100 - toPercent(decibels)}% 0 0)"
			></div>
			{#if holdsPeak}
				<div
					class={['level-peak absolute inset-0 bg-primary-300', heldPercent === 0 && 'invisible']}
					style="clip-path: inset(0 calc({100 - heldPercent}% - 1px) 0 calc({heldPercent}% - 1px))"
				></div>
			{/if}
		</div>
	{/each}
</div>

<style>
	.level-fill {
		background: linear-gradient(
			to right,
			var(--color-success-600) 0%,
			var(--color-success-400) 62%,
			var(--color-warning-500) 80%,
			var(--color-danger-500) 94%
		);
	}
</style>
