<script lang="ts">
	import { setWindowDialogs } from '@streamline/components/internal';
	import type { Snippet } from 'svelte';
	import type { DialogLayer } from './dialog-layer.svelte';
	import Dimmed from './Dimmed.svelte';

	let {
		layer,
		windowId,
		inFocus,
		children
	}: {
		layer: DialogLayer;
		windowId: string;
		/** Whether the user works in the window or in its dialogs. */
		inFocus: boolean;
		/** What is in the window. Every `Modal` in it goes to the layer, and blocks the rest of it. */
		children: Snippet;
	} = $props();

	let content: HTMLElement;

	setWindowDialogs({
		open: (dialog) => layer.open(windowId, dialog, content),
		isOpen: () => layer.has(windowId),
		isInFocus: () => inFocus
	});
</script>

<!-- The clip is here and not on the window, where it would cut the dimming off at the border. -->
<div
	bind:this={content}
	class="flex min-h-0 flex-1 flex-col overflow-hidden rounded-[calc(var(--radius-lg)-1px)]"
>
	{@render children()}
</div>
{#if layer.has(windowId)}
	<Dimmed inset="-inset-px" onpress={() => layer.focusTop(windowId)} />
{/if}
