<script lang="ts">
	import { faXmark } from '@fortawesome/free-solid-svg-icons';
	import { FontAwesomeIcon } from '@fortawesome/svelte-fontawesome';
	import { m } from './paraglide/messages.js';
	import NoticeLine from './NoticeLine.svelte';
	import type { Notice } from './types';

	interface Props {
		/** Problems that last as long as their cause does. They never close by themselves. */
		persistent: string[];
		/** What the window says after something the user did. Each one counts down, then expires. */
		notices: Notice[];
		onexpire: (notice: Notice) => void;
		ondismiss: () => void;
	}

	const { persistent, notices, onexpire, ondismiss }: Props = $props();

	let box = $state<HTMLElement>();
	let pointerOver = $state(false);
	let focusInside = $state(false);
	let isVisible = $state(document.visibilityState === 'visible');

	// A notice must not close under the pointer or the focus of the user, or in a window that can't be
	// seen. Then every notice holds, and counts from the full time again once they run.
	const isRunning = $derived(!pointerOver && !focusInside && isVisible);

	// WebKit sends no focusout when the element that has the focus is removed, as the dismiss button is
	// once the notices are gone. Without this, the next notice would hold for good.
	$effect(() => {
		void notices.length;
		if (focusInside && !box?.contains(document.activeElement)) focusInside = false;
	});
</script>

<svelte:document onvisibilitychange={() => (isVisible = document.visibilityState === 'visible')} />

<div
	bind:this={box}
	class="flex shrink-0 items-start gap-1"
	role="presentation"
	onmouseenter={() => (pointerOver = true)}
	onmouseleave={() => (pointerOver = false)}
	onfocusin={() => (focusInside = true)}
	onfocusout={() => (focusInside = false)}
>
	<div
		role="status"
		class="h-8 min-w-0 flex-1 overflow-y-auto rounded border border-primary-800 bg-primary-900 px-1.5 py-0.5 text-xs leading-tight wrap-anywhere"
	>
		{#each persistent as text (text)}
			<p class="text-danger-300 select-text">{text}</p>
		{/each}
		{#each notices as notice (notice.id)}
			<NoticeLine {notice} {isRunning} {onexpire} />
		{/each}
	</div>
	<div class="h-6 w-6 shrink-0">
		{#if notices.length > 0}
			<button
				type="button"
				title={m.library_dismiss()}
				aria-label={m.library_dismiss()}
				class="flex h-6 w-6 items-center justify-center rounded text-primary-300 hover:text-primary-50 focus-visible:ring-2 focus-visible:ring-secondary-400 focus-visible:outline-none"
				onclick={ondismiss}
			>
				<FontAwesomeIcon icon={faXmark} />
			</button>
		{/if}
	</div>
</div>
