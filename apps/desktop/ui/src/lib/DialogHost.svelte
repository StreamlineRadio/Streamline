<script lang="ts">
	import { Modal } from '@streamline/components';
	import { commands, type OpenDialog } from './bindings';
	import { translate } from './messages';

	let { dialogs }: { dialogs: OpenDialog[] } = $props();

	const current = $derived(dialogs[0]);
	const currentId = $derived(current?.id);

	// Without this report the host closes the dialog and asks natively, as the webview is not
	// showing anything.
	$effect(() => {
		if (currentId === undefined) return;
		commands
			.dialogShown(currentId)
			.catch((err) => console.warn('cannot tell the host the dialog is shown', err));
	});

	function answer(dialog: OpenDialog, choice: string) {
		commands
			.dialogAnswer(dialog.id, choice)
			.catch((err) => console.warn('cannot answer the dialog', err));
	}

	const focusOnShow = (button: HTMLButtonElement) => button.focus();
</script>

{#if current}
	{#key current.id}
		<Modal
			title={translate(current.titleKey)}
			onClose={() => answer(current, current.cancelChoice)}
			width="24rem"
		>
			<p class={current.isWarning ? 'text-danger-300' : 'text-primary-100'}>
				{translate(current.messageKey, current.params)}
			</p>
			{#snippet actions()}
				{#each current.buttons as button (button.choice)}
					<button
						type="button"
						class={[
							'rounded border px-3 py-1.5 focus:border-secondary-500 focus:outline-none',
							button.isDanger
								? 'border-danger-500 bg-danger-500 text-white hover:bg-danger-600'
								: 'border-primary-700 bg-primary-800 text-primary-100 hover:bg-primary-700'
						]}
						onclick={() => answer(current, button.choice)}
						{@attach button.choice === current.cancelChoice ? focusOnShow : undefined}
					>
						{translate(button.labelKey)}
					</button>
				{/each}
			{/snippet}
		</Modal>
	{/key}
{/if}
