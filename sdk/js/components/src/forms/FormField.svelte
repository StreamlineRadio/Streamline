<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		label: string;
		/** Shown beside the label, which should then set `aria-invalid`. It never takes more room than that line. */
		error?: string;
		children: Snippet;
	}
	const { label, error, children }: Props = $props();
</script>

<label class="flex flex-col gap-1">
	<span class="flex h-4 items-center justify-between gap-2">
		<span class="shrink-0 form-field-label">{label}</span>
		<span
			data-slot="error"
			title={error}
			class="min-w-0 truncate text-xs text-danger-300 select-text"
		>
			{error}
		</span>
	</span>
	{@render children()}
</label>
