<script lang="ts" generics="Item extends { id: number; place?: number }">
	import type { Snippet } from 'svelte';
	import { flip } from 'svelte/animate';
	import { SvelteSet } from 'svelte/reactivity';
	import type { ClassValue } from 'svelte/elements';
	import { fly } from 'svelte/transition';
	import { m } from './paraglide/messages.js';

	interface Props {
		/** The open toasts, oldest first. They show in that order, or by their `place` when they have
		 * one: the highest on top. */
		toasts: Item[];
		/** How many show at once. The older ones wait, undrawn, until there is room. */
		max?: number;
		/** Picks the ones that show, where a number doesn't say it. The others wait in the same way. */
		pick?: (newestFirst: Item[]) => Item[];
		/** The place and look of the stack. The count of waiting toasts goes under the nearest box
		 * with a position: the stack's own, or one around it when the stack scrolls. */
		class?: ClassValue;
		toast: Snippet<[Item]>;
	}

	let {
		toasts,
		max = Infinity,
		pick = (newestFirst) => newestFirst.slice(0, max),
		class: stackClass,
		toast
	}: Props = $props();

	const newestFirst = $derived([...toasts].reverse());

	/** A toast that leaves takes a little longer than the others take to move into its place. */
	const SLIDE_MS = 160;
	const LEAVE_MS = 180;
	const motion = (durationMs: number) =>
		window.matchMedia?.('(prefers-reduced-motion: reduce)').matches ? 0 : durationMs;

	// While the pointer is over the stack, a toast that closes by itself leaves a hidden gap and one
	// that opens waits, so the toasts under the pointer keep their place. A press on an X or on an
	// action asks for the stack to close up: every gap goes, and the waiting toasts that fit come
	// in. The hold ends when the pointer leaves, or when every held toast has closed, and the next
	// toast under the pointer takes it.
	let held = $state.raw<Item[] | null>(null);
	const dismissed = new SvelteSet<number>();
	let stack = $state<HTMLElement>();
	const isOpen = (item: Item) => toasts.some((open) => open.id === item.id);
	const activeHold = $derived(held?.some(isOpen) ? held : null);
	// A held toast keeps its place, and says what it says now.
	const latest = (item: Item) => toasts.find((open) => open.id === item.id) ?? item;
	const shown = $derived(
		activeHold
			? withoutClosedAtTheEnd(activeHold).map(latest)
			: [...pick(newestFirst)].sort((first, second) => (second.place ?? 0) - (first.place ?? 0))
	);
	const waiting = $derived(
		toasts.filter((open) => !shown.some((item) => item.id === open.id)).length
	);

	// Not at the press itself, as the toast only goes once its owner has closed it.
	$effect.pre(() => {
		if (held?.some((item) => dismissed.has(item.id) && !isOpen(item))) {
			const unheld = newestFirst.filter((open) => !held!.some((item) => item.id === open.id));
			held = pick([...held.filter(isOpen), ...unheld]);
		}
		// A toast that comes back was not pressed this time, so it keeps its place when it closes.
		for (const toastId of dismissed)
			if (!toasts.some((open) => open.id === toastId)) dismissed.delete(toastId);
	});

	function withoutClosedAtTheEnd(heldToasts: Item[]) {
		let end = heldToasts.length;
		while (end > 0 && !isOpen(heldToasts[end - 1])) end--;
		return heldToasts.slice(0, end);
	}

	// WebKit sends the stack no pointerleave once the element under the pointer is gone, as when the X
	// closed the bottom toast, so a move anywhere else ends the hold too, and so does leaving the page.
	function releaseOutside({ target }: PointerEvent) {
		if (held && !stack?.contains(target as Node)) held = null;
	}

	// While toasts slide up after a close, a press means the button that will be under the pointer,
	// not what is painted there now. WebKit may send no click for such a press, so it is pressed on
	// release.
	let missed: HTMLButtonElement | undefined;
	let pressedForThem = false;
	const forgetPress = () => (missed = undefined);

	function pressStart({ button, clientX, clientY, target }: PointerEvent) {
		// Only a close moves what the pointer is after. What a new toast pushes away is pressed where
		// it shows.
		const closing = button === 0 && stack!.querySelector(':scope > [data-leaving]');
		const resting = closing ? buttonRestingAt(clientX, clientY) : undefined;
		missed = resting?.contains(target as Node) ? undefined : resting;
		pressedForThem = false;
	}

	function pressEnd({ clientX, clientY }: PointerEvent) {
		if (missed && buttonRestingAt(clientX, clientY) === missed) {
			missed.click();
			pressedForThem = true;
		}
		forgetPress();
	}

	// The layout of a toast leaves the slide out, and its button keeps its place in it. The rects
	// of the two are read together, as a rect may be a frame behind the running animation.
	function buttonRestingAt(x: number, y: number) {
		const buttons = stack!.querySelectorAll<HTMLButtonElement>(
			':scope > [data-toast-id]:not([inert]) button'
		);
		return [...buttons].find((button) => {
			const toastElement = button.closest<HTMLElement>('[data-toast-id]')!;
			const origin = toastElement.offsetParent!.getBoundingClientRect();
			const painted = toastElement.getBoundingClientRect();
			const { left, top, width, height } = button.getBoundingClientRect();
			const restingLeft = origin.left + toastElement.offsetLeft + left - painted.left;
			const restingTop = origin.top + toastElement.offsetTop - stack!.scrollTop + top - painted.top;
			return (
				x >= restingLeft && x < restingLeft + width && y >= restingTop && y < restingTop + height
			);
		});
	}

	function noteDismissal(event: MouseEvent) {
		// The click the page sends for a press that was already made where it rests. From the
		// keyboard or from that press itself, `detail` is 0.
		if (pressedForThem && event.detail > 0) {
			event.stopPropagation();
			return;
		}
		const button = (event.target as Element).closest('[data-toast-dismiss]');
		const toastElement = button?.closest<HTMLElement>('[data-toast-id]');
		if (toastElement) dismissed.add(Number(toastElement.dataset.toastId));
	}

	// Where each toast is painted and how tall the stack is before it changes, as the first ones to
	// leave the flow move the rest.
	const places = new WeakMap<Element, DOMRect>();
	let heightBefore = 0;
	$effect.pre(() => {
		void shown;
		heightBefore = stack?.offsetHeight ?? 0;
		for (const toastElement of stack?.children ?? [])
			places.set(toastElement, toastElement.getBoundingClientRect());
	});

	function leave(toastElement: HTMLElement, item: Item) {
		// One that only goes back to wait is not closed, so it does not show itself out.
		if (isOpen(item)) return { duration: 0 };
		toastElement.dataset.leaving = '';
		// The others slide up from past the new end, where a stack that scrolls would cut them off.
		stack!.style.minHeight = `${heightBefore}px`;
		// Svelte takes a leaving toast out of the flow itself, but not one that is still moving.
		if (getComputedStyle(toastElement).position !== 'absolute') takeOutOfFlow(toastElement);
		return fly(toastElement, { x: 24, duration: motion(LEAVE_MS) });
	}

	function hasLeft({ currentTarget }: Event) {
		delete (currentTarget as HTMLElement).dataset.leaving;
		if (!stack!.querySelector(':scope > [data-leaving]')) stack!.style.minHeight = '';
	}

	function takeOutOfFlow(element: HTMLElement) {
		const before = places.get(element)!;
		const { width, height } = getComputedStyle(element);
		Object.assign(element.style, { position: 'absolute', width, height });
		const after = element.getBoundingClientRect();
		element.style.translate = `${before.left - after.left}px ${before.top - after.top}px`;
	}
</script>

<svelte:document
	onpointermove={releaseOutside}
	onpointerup={forgetPress}
	onpointercancel={forgetPress}
/>
<svelte:body onpointerleave={() => (held = null)} />

<div
	bind:this={stack}
	class={stackClass}
	role="presentation"
	onpointerover={() => (held = activeHold ?? shown)}
	onpointerleave={() => (held = null)}
	onpointerdowncapture={pressStart}
	onpointerupcapture={pressEnd}
	onclickcapture={noteDismissal}
>
	{#each shown as item (item.id)}
		{@const closed = !isOpen(item)}
		<div
			in:fly={{ x: 24, duration: motion(200) }}
			out:leave={item}
			onoutroend={hasLeft}
			animate:flip={{ duration: motion(SLIDE_MS) }}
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
