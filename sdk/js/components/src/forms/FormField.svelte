<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		label: string;
		/** Shown under the input, which should then set `aria-invalid`. */
		error?: string;
		children: Snippet;
	}
	const { label, error, children }: Props = $props();
</script>

<label class="flex flex-col gap-1">
	<span class="form-field-label">{label}</span>
	{@render children()}
	{#if error}
		<span class="text-xs text-danger-300 select-text">{error}</span>
	{/if}
</label>
