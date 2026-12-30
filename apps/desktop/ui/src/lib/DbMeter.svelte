<script lang="ts">
	import { FLOOR_DB, PeakHold, shareOf, toDb } from '@streamline/components/internal';
	import { onMount } from 'svelte';
	import type { ChannelLevels } from '../meters/levels';

	let { peak, rmsLevels }: { peak: ChannelLevels; rmsLevels: ChannelLevels } = $props();

	/** The marker of each channel. In dB. */
	let heldDb = $state([FLOOR_DB, FLOOR_DB]);
	let isClipping = $state([false, false]);

	const toPercent = (db: number) => shareOf(db) * 100;

	onMount(() => {
		const holds = [new PeakHold(), new PeakHold()];
		let animationFrameId = 0;

		const frame = (now: number) => {
			for (const [channel, hold] of holds.entries()) {
				const picture = hold.next(now, rmsLevels[channel], peak[channel]);
				heldDb[channel] = picture.heldDb;
				isClipping[channel] = picture.isClipping;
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
				style="clip-path: inset({100 - toPercent(toDb(rmsLevels[channel]))}% 0 0 0)"
			></div>
			<div class="meter-segments pointer-events-none absolute inset-0"></div>
			<div
				class={[
					'meter-peak absolute right-0 left-0 h-0.5 rounded-sm',
					isClipping[channel] ? 'peak-clipping' : 'bg-primary-300'
				]}
				style="bottom: calc({toPercent(heldDb[channel])}% - 1px)"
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
