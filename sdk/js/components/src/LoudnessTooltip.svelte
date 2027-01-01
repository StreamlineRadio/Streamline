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
	/**
	 * This far from the target or less is "on target": EBU R 128 allows a live programme this much.
	 */
	const ON_TARGET_LU = 1;

	let {
		id,
		loudness,
		target
	}: {
		id: string;
		/** Nothing while the host has none. */
		loudness?: MasterLoudness;
		/** In LUFS. Nothing while no target is set. */
		target?: number;
	} = $props();

	const decibels = new Intl.NumberFormat(getLocale(), {
		minimumFractionDigits: 1,
		maximumFractionDigits: 1
	});
	/** Without the `.0` of a whole number, as the menu offers it. */
	const targets = new Intl.NumberFormat(getLocale(), { maximumFractionDigits: 1 });
	/** Adding 0 makes 0 of what rounds to -0. */
	const rounded = (value: number) => Math.round(value * 10) / 10 + 0;
	const textOf = (value: number | null | undefined, unit: (inputs: { value: string }) => string) =>
		typeof value === 'number'
			? unit({ value: decibels.format(rounded(value)) })
			: m.status_bar_no_loudness();

	/** Of the short-term loudness: the momentary one jumps too much to read a difference from. */
	const comparisonOf = (shortTermLufs: number | null | undefined, targetLufs: number) => {
		if (typeof shortTermLufs !== 'number') return m.status_bar_no_loudness();
		const difference = rounded(shortTermLufs - targetLufs);
		if (Math.abs(difference) <= ON_TARGET_LU) return m.status_bar_on_target();
		const message = difference > 0 ? m.status_bar_above_target : m.status_bar_below_target;
		return message({
			difference: decibels.format(Math.abs(difference)),
			target: targets.format(targetLufs)
		});
	};

	/** The widest the line gets. Its hidden copy keeps the room, so no reading changes the size. */
	const widestComparison = $derived.by(() => {
		if (target === undefined) return '';
		const widest = { difference: decibels.format(88.8), target: targets.format(target) };
		return `${m.status_bar_above_target(widest)}\n${m.status_bar_below_target(widest)}`;
	});

	/** Of the louder channel: the number stays for as long as the marker of a meter. */
	const hold = new PeakHold();
	const read = () => {
		const { heldDb } = hold.next(performance.now(), Math.max(...(loudness?.truePeak ?? [0])));
		return {
			rows: [
				[m.status_bar_momentary(), textOf(loudness?.momentaryLufs, m.status_bar_lufs)],
				[m.status_bar_short_term(), textOf(loudness?.shortTermLufs, m.status_bar_lufs)],
				[m.status_bar_true_peak(), textOf(heldDb > FLOOR_DB ? heldDb : null, m.status_bar_dbtp)]
			],
			comparison: target === undefined ? undefined : comparisonOf(loudness?.shortTermLufs, target)
		};
	};
	let shown = $state.raw(read());

	onMount(() => {
		const timer = setInterval(() => (shown = read()), INTERVAL_MS);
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
		{#each shown.rows as [name, value] (name)}
			<dt>{name}</dt>
			<dd class="text-right tabular-nums">{value}</dd>
		{/each}
	</dl>
	{#if shown.comparison !== undefined}
		<p
			data-testid="loudness-comparison"
			data-widest={widestComparison}
			class="mt-1 tabular-nums before:invisible before:block before:h-0 before:overflow-hidden before:whitespace-pre before:content-[attr(data-widest)]"
		>
			{shown.comparison}
		</p>
	{/if}
</div>
