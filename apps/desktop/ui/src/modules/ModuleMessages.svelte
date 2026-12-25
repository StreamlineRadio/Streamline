<script lang="ts">
	import { Toast, ToastStack } from '@streamline/components';
	import { commands, type ModuleMessages } from '../lib/bindings';
	import { m } from '../paraglide/messages.js';
	import { getLocale } from '../paraglide/runtime.js';

	/**
	 * The messages of the modules that have no window. They are apart from the toasts of the app, in
	 * a card with the name and the id of the module, so nothing here looks like it is from Streamline.
	 */
	let { messagesByModule }: { messagesByModule: ModuleMessages[] } = $props();

	/** How many of a module show at once. The rest wait behind its "+N". */
	const SHOWN = 3;

	const nameOf = ({ name, moduleId }: ModuleMessages) => name[getLocale()] ?? name.en ?? moduleId;

	function close(moduleId: string, messageId: number) {
		commands
			.moduleMessageClose(moduleId, messageId)
			.catch((err) => console.warn('cannot close the message of the module', err));
	}
</script>

<!-- From the bottom up, so a message that comes leaves the ones below it in their place. -->
<div
	role="region"
	aria-label={m.module_messages()}
	class="pointer-events-none fixed right-4 bottom-8 z-30 flex max-h-[calc(100vh-6rem)] w-80 flex-col gap-5 overflow-x-hidden overflow-y-auto pb-5 text-primary-100"
>
	{#each messagesByModule as messages (messages.moduleId)}
		<div
			role="group"
			aria-label={m.module_messages_from({ module: nameOf(messages) })}
			class="pointer-events-auto relative shrink-0 rounded-lg border border-primary-600 bg-primary-900 first:mt-auto"
		>
			<p class="flex flex-col px-2 py-1 text-xs leading-tight">
				<span class="truncate font-medium">
					{m.module_messages_from({ module: nameOf(messages) })}
				</span>
				<span class="truncate text-primary-400" title={messages.moduleId} translate="no">
					{messages.moduleId}
				</span>
			</p>
			<ToastStack
				toasts={messages.open}
				max={SHOWN}
				class="flex flex-col gap-px overflow-x-clip rounded-b-lg"
			>
				{#snippet toast(message)}
					<Toast
						compact
						message={message.text}
						type={message.kind}
						durationMs={message.countdownMs}
						renewed={message.repeats}
						onClose={() => close(messages.moduleId, message.id)}
					/>
				{/snippet}
			</ToastStack>
		</div>
	{/each}
</div>
