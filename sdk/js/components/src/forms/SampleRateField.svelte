<script lang="ts">
	import { formatSampleRateKhz, parseSampleRateKhz } from './sample-rate';
	import ComboField from './ComboField.svelte';

	interface Props {
		label: string;
		value: number;
		options?: number[];
		error?: string;
		errorBelow?: 'start' | 'end';
	}
	let { label, value = $bindable(), options = [44100, 48000], error, errorBelow }: Props = $props();
</script>

<ComboField
	{label}
	bind:value
	{options}
	suffix="kHz"
	decimal
	format={formatSampleRateKhz}
	parse={parseSampleRateKhz}
	{error}
	{errorBelow}
/>
