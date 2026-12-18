<script lang="ts" generics="T extends string | number">
	import type { Snippet } from 'svelte';
	import FormField from './FormField.svelte';

	interface Props {
		label: string;
		value: T;
		error?: string;
		children: Snippet;
	}
	let { label, value = $bindable(), error, children }: Props = $props();
</script>

<FormField {label} {error}>
	<select
		bind:value
		aria-invalid={error ? true : undefined}
		class="form-input aria-invalid:border-danger-400"
	>
		{@render children()}
	</select>
</FormField>
