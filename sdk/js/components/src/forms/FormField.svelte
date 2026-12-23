<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		label: string;
		/** Shown beside the label, which should then set `aria-invalid`. It never takes more room than that line. */
		error?: string;
		/**
		 * For a field too narrow for that: shows the error under the control, from that edge of the field
		 * and past the other one when it is longer. It takes no room, so the form keeps that space free.
		 */
		errorBelow?: 'start' | 'end';
		children: Snippet;
	}
	const { label, error, errorBelow, children }: Props = $props();
</script>

<label class="relative flex flex-col gap-1">
	<span class="flex h-4 items-center justify-between gap-2">
		<span class="shrink-0 form-field-label">{label}</span>
		{#if !errorBelow}
			<span
				data-slot="error"
				title={error}
				class="min-w-0 truncate text-xs text-danger-300 select-text"
			>
				{error}
			</span>
		{/if}
	</span>
	{@render children()}
	{#if errorBelow}
		<span
			data-slot="error"
			title={error}
			class={[
				'absolute inset-x-0 top-full flex h-4 items-center text-xs whitespace-nowrap text-danger-300 select-text',
				errorBelow === 'end' && 'justify-end'
			]}
		>
			{error}
		</span>
	{/if}
</label>
