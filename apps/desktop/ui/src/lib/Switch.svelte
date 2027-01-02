<script lang="ts">
	import type { ClassValue, HTMLInputAttributes } from 'svelte/elements';

	/** A switch with its label. Whatever else it gets goes to the input, also an attachment. */
	let {
		label,
		class: classes,
		...input
	}: { label: string; class?: ClassValue } & Omit<HTMLInputAttributes, 'class'> = $props();
</script>

<!-- `relative` keeps the hidden input here, so the dialog scrolls to it when it gets the focus. -->
<label
	class={[
		'relative flex min-w-0 cursor-pointer items-start gap-2 text-primary-100 has-aria-disabled:cursor-default has-aria-disabled:opacity-50',
		classes
	]}
>
	<input type="checkbox" role="switch" class="peer sr-only" {...input} />
	<span
		class="relative mt-0.5 h-4 w-7 shrink-0 rounded-full bg-primary-400 transition-colors peer-checked:bg-secondary-600 peer-focus-visible:ring-2 peer-focus-visible:ring-secondary-300 after:absolute after:top-0.5 after:left-0.5 after:size-3 after:rounded-full after:bg-primary-950 after:transition-transform peer-checked:after:translate-x-3 peer-checked:after:bg-primary-50"
		aria-hidden="true"
	></span>
	<span class="min-w-0 wrap-anywhere">{label}</span>
</label>
