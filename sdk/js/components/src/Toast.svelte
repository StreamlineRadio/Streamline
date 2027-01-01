<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { m } from './paraglide/messages.js';
	import { FontAwesomeIcon } from '@fortawesome/svelte-fontawesome';
	import {
		faCircleCheck,
		faCircleXmark,
		faTriangleExclamation,
		faCircleInfo,
		faChevronDown,
		faXmark
	} from '@fortawesome/free-solid-svg-icons';

	interface Props {
		message: string;
		type: 'error' | 'warning' | 'success' | 'info';
		onClose: () => void;
		/** How long the toast stays open. `null` keeps it open until the user closes it. */
		durationMs?: number | null;
		actionLabel?: string;
		onAction?: () => void;
		/** Small text over the full width, at most 2 lines, with an arrow that opens the rest. */
		compact?: boolean;
		/** The toast is in a stack that grows upward. Its buttons are then at the bottom, where they keep
		 * their place when the whole message opens. */
		growsUpward?: boolean;
		/** What the close button is called, for a toast whose X does something other than dismiss. */
		closeLabel?: string;
		/** The owner holds the countdown, as the pointer does. It starts over from the full time when it lets go. */
		hold?: boolean;
		/** Changes when the owner says the same thing again: the countdown starts over from the full time. */
		renewed?: number;
		/** Other texts that the message can change to while it is open. It takes the height of the
		 * longest, so nothing under it moves. Not for a compact one. */
		roomFor?: string[];
	}
	const {
		message,
		type,
		onClose,
		durationMs = 8000,
		actionLabel,
		onAction,
		compact = false,
		growsUpward = false,
		closeLabel,
		hold = false,
		renewed = 0,
		roomFor = []
	}: Props = $props();

	const styles = {
		success: {
			surface: 'border-success-600 bg-success-950 text-success-50',
			accent: 'bg-success-500',
			glyph: 'text-success-300',
			close: 'text-success-300 hover:text-success-50',
			action: 'border-success-500 hover:bg-success-900',
			icon: faCircleCheck
		},
		error: {
			surface: 'border-danger-600 bg-danger-950 text-danger-50',
			accent: 'bg-danger-500',
			glyph: 'text-danger-300',
			close: 'text-danger-300 hover:text-danger-50',
			action: 'border-danger-500 hover:bg-danger-900',
			icon: faCircleXmark
		},
		warning: {
			surface: 'border-warning-600 bg-warning-950 text-warning-50',
			accent: 'bg-warning-500',
			glyph: 'text-warning-300',
			close: 'text-warning-300 hover:text-warning-50',
			action: 'border-warning-500 hover:bg-warning-900',
			icon: faTriangleExclamation
		},
		info: {
			surface: 'border-info-600 bg-info-950 text-info-50',
			accent: 'bg-info-500',
			glyph: 'text-info-300',
			close: 'text-info-300 hover:text-info-50',
			action: 'border-info-500 hover:bg-info-900',
			icon: faCircleInfo
		}
	} as const;
	const style = $derived(styles[type]);
	// A button is taller than a line of text. Its negative margin takes the difference off, so a message
	// of one line is as high as its text and not as high as its buttons, which left more space under
	// the text than above it. The button stays in the middle of that one line.
	const buttonMargin = $derived(compact ? '-mt-[1.5px] -mb-[3.5px]' : '-mb-1');
	const selectable = $derived((type === 'error' || type === 'warning') && 'select-text');
	// In a very low window a long text scrolls, and the X beside it stays on the screen.
	const tallest = 'max-h-[calc(100dvh-7rem)]';
	const scrollBox = `${tallest} overflow-y-auto rounded-sm focus-visible:ring-2 focus-visible:ring-secondary-300 focus-visible:outline-none`;

	// `cycle` re-keys the countdown ring so its CSS animation restarts from full. The ring takes no
	// pointer events: replaced between a press and its release, it would lose the click.
	let cycle = $state(0);
	let timer: ReturnType<typeof setTimeout>;
	let pointerOver = $state(false);
	let focusInside = $state(false);
	// Not a `$derived`: the page sends a focusout when it makes a toast that slides out inert, after
	// the toast is gone, and a handler may not read a derived of a destroyed toast.
	const isHeld = () => pointerOver || focusInside || hold;
	const ringPlayState = $derived(isHeld() ? 'paused' : 'running');
	let isGone = false;

	// A toast that expires in a hidden window would go unseen, so it counts down only while shown.
	// While the pointer is over it or the keyboard focus is inside it, it must not close under the
	// user, so it holds, and starts over from the full time once both have left.
	function startTimer() {
		clearTimeout(timer);
		if (durationMs !== null && document.visibilityState === 'visible' && !isHeld()) {
			timer = setTimeout(onClose, durationMs);
		}
	}

	function resetTimer() {
		if (isGone) return;
		cycle++;
		startTimer();
	}

	onMount(() => {
		startTimer();
		return () => {
			isGone = true;
			clearTimeout(timer);
		};
	});

	// Skips the first run, as the toast has started its countdown by then.
	let ownerState = untrack(() => [hold, renewed]);
	$effect(() => {
		if (hold === ownerState[0] && renewed === ownerState[1]) return;
		ownerState = [hold, renewed];
		untrack(resetTimer);
	});

	const messageId = $props.id();
	let opened = $state(false);
	let cutOff = $state(false);
	let scrolls = $state(false);
	// WebKitGTK gives a box that scrolls no tab stop of its own, so the keyboard couldn't scroll it.
	const keyboardScroll = $derived(
		scrolls ? { tabindex: 0, role: 'group', 'aria-labelledby': messageId } : {}
	);

	function watchScrolling(box: HTMLElement) {
		const observer = new ResizeObserver(() => (scrolls = box.scrollHeight > box.clientHeight));
		// A new text in a box that is as tall as it gets doesn't change its size, so look again.
		void message;
		observer.observe(box);
		return () => observer.disconnect();
	}

	// Lines wrap anew when the toast gets wider or narrower. An opened message shows all of it, so
	// only the 2 lines tell whether there is more.
	function watchCutOff(messageElement: HTMLElement) {
		const observer = new ResizeObserver(() => {
			if (!opened) cutOff = messageElement.scrollHeight > messageElement.clientHeight;
		});
		observer.observe(messageElement);
		return () => observer.disconnect();
	}
</script>

<svelte:document onvisibilitychange={resetTimer} />

<div
	class={[
		'relative flex items-start overflow-hidden shadow-xl',
		// The letters sit below the middle of their line, so the padding above them is smaller than the
		// padding below, and the letters get the same space on both sides.
		compact
			? 'gap-2 border-b pt-[3px] pr-1 pb-[5px] pl-2 text-xs leading-tight'
			: 'gap-3 rounded-lg border pt-2.5 pr-3 pb-3.5 pl-4 text-sm',
		style.surface
	]}
	role="alert"
	onmouseenter={() => {
		pointerOver = true;
		resetTimer();
	}}
	onmouseleave={() => {
		pointerOver = false;
		resetTimer();
	}}
	onfocusin={() => {
		focusInside = true;
		resetTimer();
	}}
	onfocusout={() => {
		focusInside = false;
		resetTimer();
	}}
>
	{#if !compact}
		<span class="absolute inset-y-0 left-0 w-1 {style.accent}" aria-hidden="true"></span>
	{/if}
	<span
		class={['shrink-0', compact ? 'leading-tight' : 'leading-5', style.glyph]}
		aria-hidden="true"
	>
		<FontAwesomeIcon icon={style.icon} />
	</span>
	<div class="flex min-w-0 flex-1 flex-col items-start gap-2 wrap-anywhere">
		{#if compact}
			<span
				id={messageId}
				class={[
					opened ? 'max-h-[calc(100cqh-0.5rem-1px)] overflow-y-auto' : 'line-clamp-2',
					selectable
				]}
				{@attach watchCutOff}
			>
				{message}
			</span>
		{:else if roomFor.length > 0}
			<span class={['grid leading-5', scrollBox]} {...keyboardScroll} {@attach watchScrolling}>
				<span id={messageId} class={['[grid-area:1/1]', selectable]}>{message}</span>
				<!-- As pseudo-element content, so that the text of the toast is only its message. -->
				{#each roomFor as text, index (index)}
					<span
						class={[
							'invisible overflow-hidden [grid-area:1/1] before:content-[attr(data-room)]',
							tallest
						]}
						aria-hidden="true"
						data-room={text}
					></span>
				{/each}
			</span>
		{:else}
			<span
				id={messageId}
				class={['leading-5', scrollBox, selectable]}
				{...keyboardScroll}
				{@attach watchScrolling}
			>
				{message}
			</span>
		{/if}
		{#if actionLabel}
			<button
				type="button"
				onclick={onAction}
				data-toast-dismiss
				class="rounded border px-2 py-0.5 text-xs font-medium {style.action}"
			>
				{actionLabel}
			</button>
		{/if}
	</div>
	{#if compact && (cutOff || opened)}
		<button
			type="button"
			onclick={() => (opened = !opened)}
			title={m.toast_whole_message()}
			aria-label={m.toast_whole_message()}
			aria-expanded={opened}
			aria-controls={messageId}
			class={[
				'flex h-5 w-5 shrink-0 items-center justify-center',
				{ 'self-end': growsUpward },
				buttonMargin,
				style.close
			]}
		>
			<span class={['flex', { 'rotate-180': opened }]}>
				<FontAwesomeIcon icon={faChevronDown} />
			</span>
		</button>
	{/if}
	<button
		onclick={onClose}
		aria-label={closeLabel ?? m.toast_dismiss()}
		data-toast-dismiss
		class={[
			'relative flex shrink-0 items-center justify-center',
			compact ? 'h-5 w-5' : 'h-6 w-6',
			{ 'self-end': growsUpward },
			buttonMargin,
			style.close
		]}
	>
		{#if durationMs !== null}
			{#key cycle}
				<svg
					class="pointer-events-none absolute inset-0 h-full w-full -rotate-90"
					viewBox="0 0 24 24"
					aria-hidden="true"
				>
					<circle
						class="toast-ring"
						cx="12"
						cy="12"
						r="11"
						pathLength="1"
						fill="none"
						stroke="currentColor"
						stroke-width="1.5"
						style="animation-duration: {durationMs}ms; animation-play-state: {ringPlayState}"
					/>
				</svg>
			{/key}
		{/if}
		<FontAwesomeIcon icon={faXmark} />
	</button>
</div>

<style>
	.toast-ring {
		stroke-dasharray: 1;
		opacity: 0.5;
		animation-name: toast-countdown;
		animation-timing-function: linear;
		animation-fill-mode: forwards;
	}
	@keyframes toast-countdown {
		from {
			stroke-dashoffset: 0;
		}
		to {
			stroke-dashoffset: 1;
		}
	}
	@media (prefers-reduced-motion: reduce) {
		.toast-ring {
			animation: none;
			opacity: 0;
		}
	}
</style>
