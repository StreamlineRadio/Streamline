<script lang="ts">
	import { faXmark } from '@fortawesome/free-solid-svg-icons';
	import { FontAwesomeIcon } from '@fortawesome/svelte-fontawesome';
	import { m } from './paraglide/messages.js';
	import type { Notice } from './types';

	interface Props {
		/** Problems that last as long as their cause does. They never close by themselves. */
		persistent: string[];
		/** What the window says after something the user did. It counts down, then calls `onclose`. */
		notices: Notice[];
		onclose: () => void;
	}

	const { persistent, notices, onclose }: Props = $props();

	/** The same times as the toasts of the app: warnings and errors take longer to read. */
	const INFO_COUNTDOWN_MS = 8_000;
	const ERROR_COUNTDOWN_MS = 15_000;

	let box = $state<HTMLElement>();
	let pointerOver = $state(false);
	let focusInside = $state(false);
	let isVisible = $state(document.visibilityState === 'visible');

	const countdownMs = $derived(
		notices.some((notice) => notice.isError) ? ERROR_COUNTDOWN_MS : INFO_COUNTDOWN_MS
	);
	const isRunning = $derived(!pointerOver && !focusInside && isVisible);

	// WebKit sends no focusout when the element that has the focus is removed, as the dismiss button is
	// once the notices are gone. Without this, the next notice would hold for good.
	$effect(() => {
		void notices.length;
		if (focusInside && !box?.contains(document.activeElement)) focusInside = false;
	});

	// A notice must not close under the pointer or the focus of the user, or in a window that can't be
	// seen. Then it holds, and counts from the full time again once it runs.
	$effect(() => {
		if (notices.length === 0 || !isRunning) return;
		const timer = setTimeout(onclose, countdownMs);
		return () => clearTimeout(timer);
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
			<p class="text-danger-300">{text}</p>
		{/each}
		{#each notices as notice, index (index)}
			<p class={notice.isError ? 'text-danger-300' : 'text-primary-200'}>{notice.text}</p>
		{/each}
	</div>
	<div class="h-6 w-6 shrink-0">
		{#if notices.length > 0}
			<button
				type="button"
				title={m.library_dismiss()}
				aria-label={m.library_dismiss()}
				class="relative flex h-6 w-6 items-center justify-center rounded text-primary-300 hover:text-primary-50 focus-visible:ring-2 focus-visible:ring-secondary-400 focus-visible:outline-none"
				onclick={onclose}
			>
				<!-- The ring takes no press: replaced between a press and its release, it would lose the click. -->
				{#key [notices, isRunning]}
					<svg
						class="pointer-events-none absolute inset-0 h-full w-full -rotate-90"
						viewBox="0 0 24 24"
						aria-hidden="true"
					>
						<circle
							class="message-ring"
							cx="12"
							cy="12"
							r="11"
							pathLength="1"
							fill="none"
							stroke="currentColor"
							stroke-width="1.5"
							style="animation-duration: {countdownMs}ms; animation-play-state: {isRunning
								? 'running'
								: 'paused'}"
						/>
					</svg>
				{/key}
				<FontAwesomeIcon icon={faXmark} />
			</button>
		{/if}
	</div>
</div>

<style>
	.message-ring {
		stroke-dasharray: 1;
		opacity: 0.5;
		animation-name: message-countdown;
		animation-timing-function: linear;
		animation-fill-mode: forwards;
	}
	@keyframes message-countdown {
		from {
			stroke-dashoffset: 0;
		}
		to {
			stroke-dashoffset: 1;
		}
	}
	@media (prefers-reduced-motion: reduce) {
		.message-ring {
			animation: none;
			opacity: 0;
		}
	}
</style>
