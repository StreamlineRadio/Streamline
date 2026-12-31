<script lang="ts" module>
	/** What else closing a window does, or leaves alone. */
	export interface ClosingNote {
		text: string;
		/** Whether it is so right now. */
		applies: boolean;
		/** Closing the window stops something. The question then always comes, with the note in red. */
		stops: boolean;
	}
</script>

<script lang="ts">
	import { Modal } from '@streamline/components';
	import { untrack } from 'svelte';
	import { m } from '../paraglide/messages.js';

	let {
		windowTitle,
		addable,
		note,
		onclose,
		oncancel
	}: {
		windowTitle: string;
		/** Whether the user can add a window of the same module again. */
		addable: boolean;
		note?: ClosingNote;
		/** Gets whether the user never wants this question again. */
		onclose: (dontAskAgain: boolean) => void;
		oncancel: () => void;
	} = $props();

	let checked = $state(false);
	let checkbox = $state<HTMLInputElement>();
	let cancelButton = $state<HTMLButtonElement>();
	const stops = $derived(note?.stops === true && note.applies);
	// It says that nothing stops, so it can stay as it was when the question came up.
	const reassurance = untrack(() => (note?.applies && !note.stops ? note.text : undefined));

	// The checkbox goes when the window starts something that closing it would stop.
	$effect(() => {
		if (stops && document.activeElement === checkbox) cancelButton?.focus();
	});
</script>

<Modal title={m.window_close_title()} eyebrow={windowTitle} onClose={oncancel} width="24rem">
	<p class="text-primary-100">
		{addable ? m.window_close_message() : m.window_close_message_not_addable()}
	</p>
	{#if reassurance}
		<p class="text-primary-300">{reassurance}</p>
	{/if}
	<!-- The warning and the checkbox are in one place, as large as the larger of the two, so nothing
	moves when the one takes over from the other. -->
	<div class="grid *:col-start-1 *:row-start-1">
		{#if note?.stops}
			<p class="invisible" aria-hidden="true">{note.text}</p>
			<p class="text-danger-300" role="alert">{stops ? note.text : ''}</p>
		{/if}
		<label
			class={['flex cursor-pointer items-center gap-2 text-primary-100', stops && 'invisible']}
		>
			<input
				bind:this={checkbox}
				type="checkbox"
				class="rounded border-primary-400 bg-primary-900 text-secondary-600 focus:ring-secondary-500"
				bind:checked
			/>
			{m.window_close_dont_ask_again()}
		</label>
	</div>
	{#snippet actions()}
		<button
			bind:this={cancelButton}
			type="button"
			class="rounded border border-primary-700 bg-primary-800 px-3 py-1.5 text-primary-100 hover:bg-primary-700 focus:border-secondary-500 focus:outline-none"
			onclick={oncancel}
			{@attach (button) => button.focus()}
		>
			{m.window_close_cancel()}
		</button>
		<button
			type="button"
			class={[
				'rounded border px-3 py-1.5 text-primary-50 focus:border-secondary-500 focus:outline-none',
				stops
					? 'border-danger-500 bg-danger-700 hover:bg-danger-600'
					: 'border-secondary-600 bg-secondary-700 hover:bg-secondary-600'
			]}
			onclick={() => onclose(checked && !stops)}
		>
			{m.window_close()}
		</button>
	{/snippet}
</Modal>
