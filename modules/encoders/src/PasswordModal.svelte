<script lang="ts">
	import { faTowerBroadcast } from '@fortawesome/free-solid-svg-icons';
	import { Modal, TextField } from '@streamline/components';
	import { m } from './paraglide/messages.js';
	import type { EnteredPassword } from './types';

	interface Props {
		encoderName: string;
		/** Starts the encoder with the password. Resolves to whether it still needs one. */
		onStart: (entered: EnteredPassword) => Promise<boolean>;
		onCancel: () => void;
	}
	const { encoderName, onStart, onCancel }: Props = $props();

	const formId = $props.id();
	let password = $state('');
	let remember = $state(false);
	let error = $state('');
	let isStarting = $state(false);

	async function submit(event: SubmitEvent & { currentTarget: HTMLFormElement }) {
		event.preventDefault();
		if (isStarting) return;
		if (password === '') {
			error = m.encoders_error_missing_password();
			event.currentTarget.querySelector('input')?.focus();
			return;
		}
		isStarting = true;
		error = (await onStart({ password, remember })) ? m.encoders_error_unsupported() : '';
		isStarting = false;
	}

	// A start that is under way can't be undone here, so the dialog stays until it is done.
	function cancel() {
		if (!isStarting) onCancel();
	}
</script>

<Modal
	title={m.encoders_password_title({ name: encoderName })}
	icon={faTowerBroadcast}
	onClose={cancel}
>
	<form id={formId} onsubmit={submit} class="flex flex-col gap-4">
		<p class="text-primary-200">{m.encoders_password_message()}</p>
		<TextField label={m.encoders_field_password()} type="password" bind:value={password} {error} />
		<label class="flex items-center gap-2 text-xs text-primary-200">
			<input
				type="checkbox"
				bind:checked={remember}
				class="rounded border-primary-400 bg-primary-900 text-secondary-600 focus:ring-secondary-500"
			/>
			{m.encoders_password_remember()}
		</label>
	</form>
	{#snippet actions()}
		<button
			type="button"
			onclick={cancel}
			class="rounded border border-primary-700 bg-primary-800 px-4 py-1.5 text-xs font-bold tracking-[0.18em] text-primary-100 uppercase transition-colors hover:border-primary-600 hover:bg-primary-700"
		>
			{m.encoders_cancel()}
		</button>
		<button
			type="submit"
			form={formId}
			class="rounded border border-secondary-600 bg-secondary-700 px-4 py-1.5 text-xs font-bold tracking-[0.18em] text-primary-50 uppercase transition-colors hover:border-secondary-500 hover:bg-secondary-600"
		>
			{m.encoders_start()}
		</button>
	{/snippet}
</Modal>
