<script lang="ts">
	import { setWindowDialogs } from '@streamline/components';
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
		isInFocus: () => inFocus
	});
</script>

<div bind:this={content} class="flex min-h-0 flex-1 flex-col">
	{@render children()}
</div>
{#if layer.has(windowId)}
	<Dimmed onpress={() => layer.focusTop(windowId)} />
{/if}
