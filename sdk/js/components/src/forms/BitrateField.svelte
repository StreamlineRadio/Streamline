<script lang="ts">
	import ComboField from './ComboField.svelte';

	interface Props {
		label: string;
		value: number;
		options?: number[];
		error?: string;
	}
	let {
		label,
		value = $bindable(),
		options = [64, 96, 128, 192, 256, 320],
		error
	}: Props = $props();
</script>

<ComboField {label} bind:value {options} suffix="kbps" {error} />
