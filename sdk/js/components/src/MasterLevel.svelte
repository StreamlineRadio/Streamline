<script lang="ts">
	import { m } from './paraglide/messages.js';

	const FLOOR_DB = -60;

	let {
		levels,
		label = m.status_bar_master_level()
	}: {
		/** The level of each channel, linear: 0 is silence and 1 is full scale. */
		levels: readonly [left: number, right: number];
		/** The name a screen reader gives it. */
		label?: string;
	} = $props();

	const toDb = (linear: number) =>
		linear > 0 ? Math.min(0, Math.max(FLOOR_DB, 20 * Math.log10(linear))) : FLOOR_DB;
	const channelDb = $derived(levels.map(toDb));
	const loudestDb = $derived(Math.round(Math.max(...channelDb)));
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
		<div class="relative flex-1 overflow-hidden rounded-sm bg-primary-800" data-channel={channel}>
			<div
				class="level-fill absolute inset-0"
				style="clip-path: inset(0 {(-decibels / -FLOOR_DB) * 100}% 0 0)"
			></div>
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
