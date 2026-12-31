<script lang="ts">
	import { on } from 'svelte/events';
	import { RESIZE_MARGIN, RESIZE_MARGIN_ON_SCROLLBAR, WINDOW_BORDER } from './geometry';

	/**
	 * A scrollbar takes every press on it, so with one at the right edge of a window only the border
	 * would resize that. So this lies over the outer pixels of the scrollbar while the pointer is
	 * there. It goes in what the window shows. A frame needs its own: the app hears no pointer there.
	 */

	let strip: HTMLElement;
	let over = $state.raw<{ scroller: Element; width: number }>();

	function followPointer({ target, buttons, clientX }: PointerEvent) {
		if (target === strip || buttons !== 0) return;
		over = undefined;
		const fromEdge = strip.getBoundingClientRect().right - clientX;
		if (fromEdge > RESIZE_MARGIN || !(target instanceof Element)) return;
		if (!['auto', 'scroll'].includes(getComputedStyle(target).overflowY)) return;
		// One that keeps its room takes presses too while there is nothing to scroll.
		const scrolls = target.scrollHeight > target.clientHeight;
		const width = (scrolls ? RESIZE_MARGIN_ON_SCROLLBAR : RESIZE_MARGIN) - WINDOW_BORDER;
		if (fromEdge <= width) over = { scroller: target, width };
	}
</script>

<div
	bind:this={strip}
	role="presentation"
	class="absolute inset-y-0 right-0 z-30"
	style:width="{over?.width ?? 0}px"
	data-resize-edge
	onpointerleave={() => (over = undefined)}
	onwheel={({ deltaY }) => over?.scroller.scrollBy(0, deltaY)}
	{@attach (element) => on(element.parentElement!, 'pointermove', followPointer, { capture: true })}
></div>
