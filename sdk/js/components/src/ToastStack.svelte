<script lang="ts" generics="Item extends { id: number }">
	import type { Snippet } from 'svelte';
	import { SvelteSet } from 'svelte/reactivity';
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

	// While the pointer is over the stack, a toast that closes by itself leaves a hidden gap and one
	// that opens waits, so the toasts under the pointer keep their place. A toast the user closes
	// with its X leaves no gap: that press asks for the others to move up, and for the next one
	// waiting to come in. The hold ends when the pointer leaves, or when every held toast has
	// closed, and the next toast under the pointer takes it.
	let held = $state.raw<Item[] | null>(null);
	const dismissed = new SvelteSet<number>();
	let stack = $state<HTMLElement>();
	const isOpen = (item: Item) => toasts.some((open) => open.id === item.id);
	const activeHold = $derived(held?.some(isOpen) ? held : null);
	const shown = $derived(
		activeHold ? withoutClosedAtTheEnd(activeHold) : newestFirst.slice(0, max)
	);
	const waiting = $derived(
		toasts.filter((open) => !shown.some((item) => item.id === open.id)).length
	);

	// Not at the press itself, as the toast only goes once its owner has closed it.
	$effect.pre(() => {
		if (!held) return;
		const kept = held.filter((item) => isOpen(item) || !dismissed.has(item.id));
		const freed = held.length - kept.length;
		if (freed === 0) return;
		const unheld = newestFirst.filter((open) => !held!.some((item) => item.id === open.id));
		held = [...kept, ...unheld.slice(0, freed)];
	});

	function withoutClosedAtTheEnd(heldToasts: Item[]) {
		let end = heldToasts.length;
		while (end > 0 && !isOpen(heldToasts[end - 1])) end--;
		return heldToasts.slice(0, end);
	}

	// WebKit sends no pointerleave once the element under the pointer is gone, as when the X closed
	// the bottom toast, so a move anywhere else ends the hold too.
	function releaseOutside({ target }: PointerEvent) {
		if (held && !stack?.contains(target as Node)) held = null;
	}

	// A click also comes from the keyboard on a button.
	function noteDismissal({ target }: Event) {
		const button = target instanceof Element ? target.closest('[data-toast-dismiss]') : null;
		const toastElement = button?.closest<HTMLElement>('[data-toast-id]');
		if (toastElement) dismissed.add(Number(toastElement.dataset.toastId));
	}
</script>

<svelte:document onpointermove={releaseOutside} />

<div
	bind:this={stack}
	class={stackClass}
	role="presentation"
	onpointerover={() => (held = activeHold ?? shown)}
	onpointerleave={() => (held = null)}
	onclickcapture={noteDismissal}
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
