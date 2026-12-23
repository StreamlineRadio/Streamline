<script lang="ts">
	import FormField from './FormField.svelte';

	interface Props {
		label: string;
		value: string;
		placeholder?: string;
		type?: 'text' | 'password';
		mono?: boolean;
		error?: string;
		errorBelow?: 'start' | 'end';
	}
	let {
		label,
		value = $bindable(),
		placeholder = '',
		type = 'text',
		mono = false,
		error,
		errorBelow
	}: Props = $props();
</script>

<FormField {label} {error} {errorBelow}>
	{#if type === 'password'}
		<input
			type="password"
			bind:value
			{placeholder}
			aria-invalid={error ? true : undefined}
			class={['form-input aria-invalid:border-danger-400', mono && 'font-mono text-xs']}
		/>
	{:else}
		<input
			type="text"
			bind:value
			{placeholder}
			aria-invalid={error ? true : undefined}
			class={['form-input aria-invalid:border-danger-400', mono && 'font-mono text-xs']}
		/>
	{/if}
</FormField>
