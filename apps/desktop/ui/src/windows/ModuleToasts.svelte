<script lang="ts">
	import { Toast, ToastStack } from '@streamline/components/internal';
	import { m } from '../paraglide/messages.js';
	import type { WindowToast } from './window-toasts.svelte';

	let {
		toasts,
		onclose,
		onfold,
		onfit,
		paused = false
	}: {
		toasts: WindowToast[];
		onclose: (toastId: number) => void;
		/** The X of a toast that lasts. The window then shows the toast as an icon in its title bar. */
		onfold: (toastId: number) => void;
		/** How many toasts fit at once, when the window gets its size. The owner brings a repeat of a waiting one to the front. */
		onfit: (fits: number) => void;
		/** The countdowns hold, as while a dialog of the window dims it, and start over once it is gone. */
		paused?: boolean;
	} = $props();

	/** A compact toast of 2 lines with the gap below it, in px. */
	const TOAST_HEIGHT = 40;

	/** As the app's own toasts: 8 s for information and success, 15 s for warnings and errors. */
	const countdownMs = (kind: WindowToast['kind']) =>
		kind === 'info' || kind === 'success' ? 8_000 : 15_000;

	let layer = $state<HTMLElement>();
	let height = $state(0);
	/** A folded toast is not drawn and does not wait: it is in the icon of the title bar. */
	const unfolded = $derived(toasts.filter((windowToast) => !windowToast.folded));
	/** The toasts take the top third of the window, and at least one shows. */
	const max = $derived(Math.max(1, Math.floor(height / 3 / TOAST_HEIGHT)));
	$effect(() => onfit(max));

	/** Where the keyboard focus was in the window before it went into a toast. */
	let focusBefore: HTMLElement | null = null;

	function rememberFocusBefore({ relatedTarget }: FocusEvent) {
		const from = relatedTarget instanceof HTMLElement ? relatedTarget : null;
		if (from && layer?.contains(from)) return;
		focusBefore = from && layer?.closest('[data-window-id]')?.contains(from) ? from : null;
	}

	// Runs before the toast that has the focus goes, or turns into a gap that keeps its place, so the
	// focus stays in the window and the module keeps its keys.
	$effect.pre(() => {
		const openIds = unfolded.map((toast) => String(toast.id));
		const focusedToast = document.activeElement?.closest<HTMLElement>('[data-toast-id]');
		if (!focusedToast || !layer?.contains(focusedToast)) return;
		if (openIds.includes(focusedToast.dataset.toastId ?? '')) return;
		if (focusBefore?.isConnected) {
			focusBefore.focus();
		} else if (document.activeElement instanceof HTMLElement) {
			document.activeElement.blur();
		}
	});
</script>

<div
	bind:this={layer}
	bind:clientHeight={height}
	class="[container-type:size] pointer-events-none absolute inset-0 z-30"
	data-module-toasts
	onfocusin={rememberFocusBefore}
>
	<!-- No taller than the window, so an opened toast scrolls the stack instead of running past the
	bottom. The count of waiting toasts is placed by this box, outside the scroll box. -->
	<div class="relative flex max-h-full flex-col">
		<ToastStack
			toasts={unfolded}
			{max}
			class="pointer-events-auto flex min-h-0 flex-col gap-px overflow-x-hidden overflow-y-auto"
		>
			{#snippet toast(windowToast)}
				<Toast
					compact
					message={windowToast.text}
					type={windowToast.kind}
					durationMs={windowToast.lasting ? null : countdownMs(windowToast.kind)}
					closeLabel={windowToast.lasting ? m.window_toast_hide() : undefined}
					hold={paused}
					renewed={windowToast.repeats}
					onClose={() => (windowToast.lasting ? onfold(windowToast.id) : onclose(windowToast.id))}
				/>
			{/snippet}
		</ToastStack>
	</div>
</div>
