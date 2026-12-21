<script lang="ts" generics="Item extends { id: number }">
	import type { Snippet } from 'svelte';
	import type { ClassValue } from 'svelte/elements';
	import { fly } from 'svelte/transition';
	import { m } from './paraglide/messages.js';

	interface Props {
		/** The open toasts, oldest first. */
		toasts: Item[];
		/** How many show at once. The older ones wait, undrawn, until there is room. */
		max?: number;
		/** The place and look of the stack. The count of waiting toasts goes under the nearest box
		 * with a position: the stack's own, or one around it when the stack scrolls. */
		class?: ClassValue;
		toast: Snippet<[Item]>;
	}

	let { toasts, max = Infinity, class: stackClass, toast }: Props = $props();

	const newestFirst = $derived([...toasts].reverse());

	// While the pointer is over the stack, a toast that closes leaves a hidden gap and one that
	// opens waits, so the toasts under the pointer keep their place. The hold ends when the pointer
	// leaves, or when every held toast has closed, and the next toast under the pointer takes it.
	let held = $state.raw<Item[] | null>(null);
	const isOpen = (item: Item) => toasts.some((open) => open.id === item.id);
	const activeHold = $derived(held?.some(isOpen) ? held : null);
	const shown = $derived(
		activeHold ? withoutClosedAtTheEnd(activeHold) : newestFirst.slice(0, max)
	);
	const waiting = $derived(
		toasts.filter((open) => !shown.some((item) => item.id === open.id)).length
	);

	function withoutClosedAtTheEnd(heldToasts: Item[]) {
		let end = heldToasts.length;
		while (end > 0 && !isOpen(heldToasts[end - 1])) end--;
		return heldToasts.slice(0, end);
	}
</script>

<div
	class={stackClass}
	role="presentation"
	onpointerover={() => (held = activeHold ?? shown)}
	onpointerleave={() => (held = null)}
>
	{#each shown as item (item.id)}
		{@const closed = !isOpen(item)}
		<div
			in:fly={{ x: 24, duration: 200 }}
			class={{ invisible: closed }}
			inert={closed}
			data-toast-id={item.id}
		>
			{@render toast(item)}
		</div>
	{/each}
	{#if waiting > 0}
		<span
			class="absolute top-full right-1 mt-0.5 rounded bg-primary-800 px-1.5 text-[0.65rem] leading-4 text-primary-100 shadow"
		>
			<span aria-hidden="true">{m.toast_more({ count: waiting })}</span>
			<span class="sr-only">{m.toast_more_waiting({ count: waiting })}</span>
		</span>
	{/if}
</div>
