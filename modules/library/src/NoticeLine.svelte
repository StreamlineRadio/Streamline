<script lang="ts">
	import type { Notice } from './types';

	interface Props {
		notice: Notice;
		/** Whether its time runs. It does not while the user is on it or the window can't be seen. */
		isRunning: boolean;
		onexpire: (notice: Notice) => void;
	}

	const { notice, isRunning, onexpire }: Props = $props();

	/** The same times as the toasts of the app: warnings and errors take longer to read. */
	const INFO_COUNTDOWN_MS = 8_000;
	const ERROR_COUNTDOWN_MS = 15_000;

	const countdownMs = $derived(notice.isError ? ERROR_COUNTDOWN_MS : INFO_COUNTDOWN_MS);

	$effect(() => {
		if (!isRunning) return;
		const timer = setTimeout(() => onexpire(notice), countdownMs);
		return () => clearTimeout(timer);
	});
</script>

<p class={notice.isError ? 'text-danger-300 select-text' : 'text-primary-200'}>
	{notice.text}{#key isRunning}<svg
			class="ml-1 inline-block h-3 w-3 -rotate-90 align-text-bottom"
			viewBox="0 0 24 24"
			aria-hidden="true"
		>
			<circle
				class="message-ring"
				cx="12"
				cy="12"
				r="10"
				pathLength="1"
				fill="none"
				stroke="currentColor"
				stroke-width="3"
				style="animation-duration: {countdownMs}ms; animation-play-state: {isRunning
					? 'running'
					: 'paused'}"
			/>
		</svg>{/key}
</p>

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
