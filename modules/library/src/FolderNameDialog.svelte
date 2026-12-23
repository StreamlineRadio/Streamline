<script lang="ts">
	import { Modal } from '@streamline/components';
	import { m } from './paraglide/messages.js';

	interface Props {
		title: string;
		/** The name the box starts with. */
		name: string;
		submitLabel: string;
		/** Why the last name was refused, with the free numbered name when it was taken. */
		error: { text: string; newName?: string } | null;
		onsubmit: (name: string) => void;
		onusenumbered: (newName: string) => void;
		oncancel: () => void;
	}

	const { title, name, submitLabel, error, onsubmit, onusenumbered, oncancel }: Props = $props();

	/** What a folder name holds, as the host cuts it. */
	const MAX_NAME_CHARS = 255;

	const nameId = $props.id();
	// The box starts with the name it was given, then holds what the user types.
	// svelte-ignore state_referenced_locally
	let typed = $state(name);
	const isBlank = $derived(typed.trim() === '');

	function submit(event: SubmitEvent) {
		event.preventDefault();
		if (!isBlank) onsubmit(typed);
	}

	function focusAndSelect(input: HTMLInputElement) {
		input.focus();
		input.select();
	}
</script>

<Modal {title} onClose={oncancel} width="24rem">
	<form id="{nameId}-form" class="flex flex-col gap-1.5" onsubmit={submit}>
		<label for="{nameId}-name" class="text-xs text-primary-300">{m.library_folder_name()}</label>
		<input
			id="{nameId}-name"
			type="text"
			class="form-input"
			maxlength={MAX_NAME_CHARS}
			bind:value={typed}
			{@attach focusAndSelect}
		/>
		<div data-name-error class="flex h-14 flex-col items-start gap-1 overflow-hidden" role="alert">
			{#if error}
				<p class="line-clamp-2 text-xs wrap-anywhere text-danger-300 select-text">{error.text}</p>
				{#if error.newName}
					{@const newName = error.newName}
					<button
						type="button"
						class="h-6 max-w-full shrink-0 truncate rounded border border-primary-700 bg-primary-800 px-2 text-xs text-primary-100 hover:bg-primary-700 focus:border-secondary-500 focus:outline-none"
						onclick={() => onusenumbered(newName)}
					>
						{m.library_use_name({ name: newName })}
					</button>
				{/if}
			{/if}
		</div>
	</form>
	{#snippet actions()}
		<button
			type="button"
			class="rounded border border-primary-700 bg-primary-800 px-3 py-1.5 text-primary-100 hover:bg-primary-700 focus:border-secondary-500 focus:outline-none"
			onclick={oncancel}
		>
			{m.library_cancel()}
		</button>
		<button
			type="submit"
			form="{nameId}-form"
			class="rounded border border-secondary-600 bg-secondary-700 px-3 py-1.5 text-primary-50 hover:bg-secondary-600 focus:border-secondary-500 focus:outline-none disabled:opacity-50"
			disabled={isBlank}
		>
			{submitLabel}
		</button>
	{/snippet}
</Modal>
