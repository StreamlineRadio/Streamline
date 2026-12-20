<script lang="ts">
	import { Toast } from '@streamline/components';
	import { fly } from 'svelte/transition';
	import { commands, type OpenToast } from './bindings';
	import { translate } from './messages';

	let { toasts }: { toasts: OpenToast[] } = $props();

	// A stack taller than the window runs off the bottom and clips the oldest toasts, not the newest.
	const newestFirst = $derived([...toasts].reverse());

	// While the pointer is over the stack, a toast that closes leaves a hidden gap and one that
	// opens waits, so the toasts under the pointer keep their place. The hold ends when the pointer
	// leaves, or when every held toast has closed, and the next toast under the pointer takes it.
	let held = $state.raw<OpenToast[] | null>(null);
	const isOpen = (toast: OpenToast) => toasts.some((open) => open.id === toast.id);
	const activeHold = $derived(held?.some(isOpen) ? held : null);
	const shown = $derived(activeHold ? withoutClosedAtTheEnd(activeHold) : newestFirst);

	function withoutClosedAtTheEnd(heldToasts: OpenToast[]) {
		let end = heldToasts.length;
		while (end > 0 && !isOpen(heldToasts[end - 1])) end--;
		return heldToasts.slice(0, end);
	}

	function close(toast: OpenToast, actionClicked: boolean) {
		commands
			.toastClose(toast.id, actionClicked)
			.catch((err) => console.warn('cannot tell the host the toast is closed', err));
	}
</script>

<div
	class="fixed top-[4.5rem] right-4 z-50 flex max-w-sm flex-col gap-2 text-primary-100"
	role="presentation"
	onpointerover={() => (held = activeHold ?? newestFirst)}
	onpointerleave={() => (held = null)}
>
	{#each shown as toast (toast.id)}
		{@const closed = !isOpen(toast)}
		<div in:fly={{ x: 24, duration: 200 }} class={{ invisible: closed }} inert={closed}>
			<Toast
				message={translate(toast.messageKey, toast.params)}
				type={toast.kind}
				durationMs={toast.countdownMs ?? null}
				actionLabel={toast.actionKey ? translate(toast.actionKey) : undefined}
				onAction={() => close(toast, true)}
				onClose={() => close(toast, false)}
			/>
		</div>
	{/each}
</div>
