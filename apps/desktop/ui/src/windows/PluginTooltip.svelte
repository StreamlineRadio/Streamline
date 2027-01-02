<script lang="ts">
	import { m } from '../paraglide/messages.js';

	/**
	 * Tells at the title of a window which plugin it is of, and all of the title when that is cut off. It
	 * lies on top of everything, so nothing moves for it.
	 */
	let {
		title,
		plugin,
		anchor
	}: {
		/** Only of one that is cut off. */
		title?: string;
		plugin: string;
		anchor: DOMRect;
	} = $props();

	/** How close to the edge of the page it may come. */
	const MARGIN = 4;

	let width = $state(0);
	let height = $state(0);
	const left = $derived(Math.max(MARGIN, Math.min(anchor.left, innerWidth - width - MARGIN)));
	const fitsBelow = $derived(anchor.bottom + height <= innerHeight - MARGIN);
	const top = $derived(fitsBelow ? anchor.bottom : Math.max(MARGIN, anchor.top - height));

	/** The top layer of the browser is in front of every window. An old webview does not have it. */
	function putOnTop(element: HTMLElement) {
		if (!element.showPopover) return;
		element.setAttribute('popover', 'manual');
		element.showPopover();
	}
</script>

<div
	role="tooltip"
	class="pointer-events-none fixed inset-auto z-40 m-0 w-max max-w-[min(20rem,calc(100vw-8px))] rounded border border-primary-700 bg-primary-950 px-2 py-1 text-left text-xs wrap-anywhere text-primary-100 shadow-xl"
	style:left="{left}px"
	style:top="{top}px"
	bind:offsetWidth={width}
	bind:offsetHeight={height}
	{@attach putOnTop}
>
	{#if title}
		<p class="font-medium">{title}</p>
	{/if}
	<p>{plugin}</p>
	<p class="text-primary-300">{m.window_rename_hint()}</p>
</div>
