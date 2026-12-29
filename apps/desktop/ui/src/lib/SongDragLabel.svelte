<script lang="ts">
	import { songDragLabel } from './song-drag-label.svelte';

	/** How far the label is from the pointer, whose picture covers what is right beside it. */
	const GAP = 16;

	let width = $state(0);
	let height = $state(0);
	let windowWidth = $state(0);
	let windowHeight = $state(0);

	const label = $derived(songDragLabel.current);

	/**
	 * Past the pointer, or before it where the window ends. The pointer can be outside of the window
	 * during a drag, and then the label waits at the edge.
	 */
	function beside(pointer: number, size: number, windowSize: number) {
		const past = pointer + GAP;
		const place = past + size <= windowSize ? past : pointer - GAP - size;
		return Math.max(0, Math.min(place, windowSize - size));
	}
</script>

<svelte:window bind:innerWidth={windowWidth} bind:innerHeight={windowHeight} />

{#if label}
	<div
		bind:offsetWidth={width}
		bind:offsetHeight={height}
		class="pointer-events-none fixed top-0 left-0 z-50 max-w-[min(16rem,50vw)] truncate rounded border border-secondary-500 bg-primary-900 px-2 py-1 text-xs text-primary-100 shadow-xl"
		style:transform="translate({beside(label.x, width, windowWidth)}px, {beside(
			label.y,
			height,
			windowHeight
		)}px)"
		dir="auto"
		aria-hidden="true"
		data-song-drag-label
	>
		{label.text}
	</div>
{/if}
