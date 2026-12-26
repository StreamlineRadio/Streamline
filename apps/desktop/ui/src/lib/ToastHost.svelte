<script lang="ts">
	import { Toast, ToastStack } from '@streamline/components/internal';
	import { commands, type OpenToast } from './bindings';
	import { translate } from './messages';

	let { toasts }: { toasts: OpenToast[] } = $props();

	function close(toast: OpenToast, actionClicked: boolean) {
		commands
			.toastClose(toast.id, actionClicked)
			.catch((err) => console.warn('cannot tell the host the toast is closed', err));
	}
</script>

<!-- A stack taller than the window runs off the bottom and clips the oldest toasts, not the newest. -->
<ToastStack
	{toasts}
	class="fixed top-[4.5rem] right-4 z-50 flex max-w-sm flex-col gap-2 text-primary-100"
>
	{#snippet toast(openToast)}
		<Toast
			message={translate(openToast.messageKey, openToast.params)}
			type={openToast.kind}
			durationMs={openToast.countdownMs ?? null}
			actionLabel={openToast.actionKey ? translate(openToast.actionKey) : undefined}
			onAction={() => close(openToast, true)}
			onClose={() => close(openToast, false)}
		/>
	{/snippet}
</ToastStack>
