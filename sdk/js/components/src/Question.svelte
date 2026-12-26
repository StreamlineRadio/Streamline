<script lang="ts">
	import Modal from './Modal.svelte';

	interface Answer {
		label: string;
		/** Takes something away, so it looks like it. */
		destructive?: boolean;
		/** Gets whether the checkbox is ticked. */
		onselect: (checked: boolean) => void;
	}

	interface Props {
		title: string;
		eyebrow?: string;
		text: string;
		note?: string;
		/**
		 * The note while the checkbox is ticked. Both notes take the room of the longer one, so the
		 * checkbox stays where it is clicked.
		 */
		checkedNote?: string;
		/** A checkbox under the text, off at the start. */
		checkboxLabel?: string;
		/** The buttons after the one that cancels, which has the focus. */
		answers: Answer[];
		cancelLabel: string;
		oncancel: () => void;
	}

	const {
		title,
		eyebrow,
		text,
		note,
		checkedNote,
		checkboxLabel,
		answers,
		cancelLabel,
		oncancel
	}: Props = $props();

	let checked = $state(false);
</script>

<Modal {title} {eyebrow} onClose={oncancel} width="24rem">
	<p class="wrap-anywhere whitespace-pre-line text-primary-100">{text}</p>
	{#if checkedNote}
		<div class="grid">
			<p class={['col-start-1 row-start-1 text-primary-300', checked && 'invisible']}>{note}</p>
			<p class={['col-start-1 row-start-1 text-primary-300', !checked && 'invisible']}>
				{checkedNote}
			</p>
		</div>
	{:else if note}
		<p class="text-primary-300">{note}</p>
	{/if}
	{#if checkboxLabel}
		<label class="flex cursor-pointer items-center gap-2 text-primary-100">
			<input
				type="checkbox"
				class="rounded border-primary-400 bg-primary-900 text-secondary-600 focus:ring-secondary-500"
				bind:checked
			/>
			{checkboxLabel}
		</label>
	{/if}
	{#snippet actions()}
		<!-- With little height, a second row of buttons would leave no room for the text. -->
		<div
			class="flex min-w-0 flex-wrap justify-end gap-2 [@container_(max-height:20rem)]:flex-nowrap"
		>
			<button
				type="button"
				class="max-w-full truncate rounded border border-primary-700 bg-primary-800 px-3 py-1.5 text-primary-100 hover:bg-primary-700 focus:border-secondary-500 focus:outline-none"
				title={cancelLabel}
				onclick={oncancel}
				{@attach (button) => button.focus()}
			>
				{cancelLabel}
			</button>
			{#each answers as answer (answer.label)}
				<button
					type="button"
					class={[
						'max-w-full truncate rounded border px-3 py-1.5 focus:border-secondary-500 focus:outline-none',
						answer.destructive
							? 'border-danger-500 bg-danger-700 text-primary-50 hover:bg-danger-600'
							: 'border-secondary-600 bg-secondary-700 text-primary-50 hover:bg-secondary-600'
					]}
					title={answer.label}
					onclick={() => answer.onselect(checked)}
				>
					{answer.label}
				</button>
			{/each}
		</div>
	{/snippet}
</Modal>
