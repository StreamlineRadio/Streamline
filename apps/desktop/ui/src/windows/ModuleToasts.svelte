<script lang="ts">
	import { Toast, ToastStack } from '@streamline/components';
	import type { WindowToast } from './window-toasts.svelte';

	let { toasts, onclose }: { toasts: WindowToast[]; onclose: (toastId: number) => void } = $props();

	/** A compact toast of 2 lines with the gap below it, in px. */
	const TOAST_HEIGHT = 40;

	/** As the app's own toasts: 8 s for information and success, 15 s for warnings and errors. */
	const countdownMs = (kind: WindowToast['kind']) =>
		kind === 'info' || kind === 'success' ? 8_000 : 15_000;

	let layer = $state<HTMLElement>();
	let height = $state(0);
	/** The toasts take the top third of the window, and at least one shows. */
	const max = $derived(Math.max(1, Math.floor(height / 3 / TOAST_HEIGHT)));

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
		const openIds = toasts.map((toast) => String(toast.id));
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
	bottom. Only then: toasts that slide reach past the stack, and a press would scroll it to them.
	The count of waiting toasts is placed by this box, outside the scroll box. -->
	<div class="relative flex max-h-full flex-col">
		<ToastStack
			{toasts}
			{max}
			class="pointer-events-auto flex min-h-0 flex-col gap-px overflow-clip has-aria-expanded:overflow-x-hidden has-aria-expanded:overflow-y-auto"
		>
			{#snippet toast(windowToast)}
				<Toast
					compact
					message={windowToast.text}
					type={windowToast.kind}
					durationMs={countdownMs(windowToast.kind)}
					onClose={() => onclose(windowToast.id)}
				/>
			{/snippet}
		</ToastStack>
	</div>
</div>
