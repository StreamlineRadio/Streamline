<script lang="ts">
	import { onMount } from 'svelte';
	import type { MasterLoudness } from './interfaces';
	import { m } from './paraglide/messages.js';
	import { getLocale } from './paraglide/runtime.js';
	import { FLOOR_DB, PeakHold } from './peak-hold';

	/**
	 * New values come 30 times a second, and nobody can read numbers that change that often. A true
	 * peak stays for 300 ms, so this misses none.
	 */
	const INTERVAL_MS = 200;

	let {
		id,
		loudness
	}: {
		id: string;
		/** Nothing while the host has none. */
		loudness?: MasterLoudness;
	} = $props();

	const decibels = new Intl.NumberFormat(getLocale(), {
		minimumFractionDigits: 1,
		maximumFractionDigits: 1
	});
	/** Adding 0 makes 0 of what rounds to -0. */
	const rounded = (value: number) => Math.round(value * 10) / 10 + 0;
	const textOf = (value: number | null | undefined, unit: (inputs: { value: string }) => string) =>
		typeof value === 'number'
			? unit({ value: decibels.format(rounded(value)) })
			: m.status_bar_no_loudness();

	/** Of the louder channel: the number stays for as long as the marker of a meter. */
	const hold = new PeakHold();
	const read = () => {
		const { heldDb } = hold.next(performance.now(), Math.max(...(loudness?.truePeak ?? [0])));
		return [
			[m.status_bar_momentary(), textOf(loudness?.momentaryLufs, m.status_bar_lufs)],
			[m.status_bar_short_term(), textOf(loudness?.shortTermLufs, m.status_bar_lufs)],
			[m.status_bar_true_peak(), textOf(heldDb > FLOOR_DB ? heldDb : null, m.status_bar_dbtp)]
		];
	};
	let rows = $state.raw(read());

	onMount(() => {
		const timer = setInterval(() => (rows = read()), INTERVAL_MS);
		return () => clearInterval(timer);
	});
</script>

<div
	role="tooltip"
	{id}
	class="pointer-events-none absolute right-0 bottom-full z-10 mb-2 w-max rounded-sm border border-primary-700 bg-primary-900 px-3 py-2 text-primary-100 shadow-lg"
>
	<p class="font-semibold">{m.status_bar_loudness()}</p>
	<dl class="mt-1 grid grid-cols-[auto_5rem] gap-x-4">
		{#each rows as [name, value] (name)}
			<dt>{name}</dt>
			<dd class="text-right tabular-nums">{value}</dd>
		{/each}
	</dl>
</div>
