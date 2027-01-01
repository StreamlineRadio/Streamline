<script lang="ts">
	import { Toast, ToastStack } from '@streamline/components/internal';
	import {
		failureReason,
		reasonsWhileTrying,
		type EncoderFailure
	} from '@streamline/module-encoders';
	import { getLocale } from '../paraglide/runtime.js';
	import { commands, type OpenToast } from './bindings';
	import { translate } from './messages';

	let { toasts }: { toasts: OpenToast[] } = $props();

	// A message about an encoder has the kind of its problem, and the Encoders module has the words.
	function textOf({ messageKey, params }: OpenToast) {
		const { failure, afterOutage } = params;
		if (typeof failure !== 'string') return translate(messageKey, params);
		const reason = failureReason(failure as EncoderFailure, afterOutage === true, getLocale());
		return translate(messageKey, { ...params, reason });
	}

	// One that keeps trying can get another reason while it is open.
	function otherTexts({ messageKey, params }: OpenToast) {
		if (!messageKey.startsWith('encoder_keeps_failing')) return undefined;
		return reasonsWhileTrying(getLocale()).map((reason) =>
			translate('encoder_keeps_failing', { ...params, reason })
		);
	}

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
			message={textOf(openToast)}
			roomFor={otherTexts(openToast)}
			type={openToast.kind}
			durationMs={openToast.countdownMs ?? null}
			actionLabel={openToast.actionKey ? translate(openToast.actionKey) : undefined}
			onAction={() => close(openToast, true)}
			onClose={() => close(openToast, false)}
		/>
	{/snippet}
</ToastStack>
