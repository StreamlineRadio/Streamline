<script lang="ts">
	import { m } from '../paraglide/messages.js';

	/** All of a title that is cut in its title bar. It lies on top of everything, so nothing moves for it. */
	const { id, title, anchor }: { id: string; title: string; anchor: DOMRect } = $props();

	/** How close to the edge of the page it may come. */
	const MARGIN = 4;

	let left = $state(0);
	let top = $state(0);

	function open(element: HTMLElement) {
		// The top layer of the browser is in front of every window. An old webview does not have it.
		if (element.showPopover) {
			element.setAttribute('popover', 'manual');
			element.showPopover();
		}
		const { width, height } = element.getBoundingClientRect();
		left = Math.max(MARGIN, Math.min(anchor.left, window.innerWidth - width - MARGIN));
		const fitsBelow = anchor.bottom + height <= window.innerHeight - MARGIN;
		top = fitsBelow ? anchor.bottom : Math.max(MARGIN, anchor.top - height);
	}
</script>

<div
	{id}
	role="tooltip"
	class="pointer-events-none fixed inset-auto z-40 m-0 w-max max-w-[min(20rem,calc(100vw-8px))] animate-[stay-hidden_500ms] rounded border border-primary-700 bg-primary-950 px-2 py-1 text-left text-xs wrap-anywhere text-primary-100 shadow-xl"
	style:left="{left}px"
	style:top="{top}px"
	{@attach open}
>
	<p class="font-medium">{title}</p>
	<p class="text-primary-300">{m.window_rename_hint()}</p>
</div>
