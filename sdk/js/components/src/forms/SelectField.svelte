<script lang="ts" generics="T extends string | number">
	import type { Snippet } from 'svelte';
	import FormField from './FormField.svelte';

	interface Props {
		label: string;
		value: T;
		error?: string;
		errorBelow?: 'start' | 'end';
		children: Snippet;
	}
	let { label, value = $bindable(), error, errorBelow, children }: Props = $props();
</script>

<FormField {label} {error} {errorBelow}>
	<select
		bind:value
		aria-invalid={error ? true : undefined}
		class="form-input truncate pr-7 aria-invalid:border-danger-400"
	>
		{@render children()}
	</select>
</FormField>
