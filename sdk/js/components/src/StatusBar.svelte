<script lang="ts" module>
	export interface EncoderStatus {
		status: 'idle' | 'connecting' | 'streaming' | 'error' | 'stopped';
	}
</script>

<script lang="ts">
	import { onMount, onDestroy } from 'svelte';
	import OnAirIndicator from './OnAirIndicator.svelte';
	import { getLocale } from './paraglide/runtime.js';
	import { m } from './paraglide/messages.js';

	interface Props {
		version: string;
		cpuUsage?: number;
		encoderStatuses?: EncoderStatus[];
		onAir?: boolean;
	}
	let { version, cpuUsage, encoderStatuses = [], onAir = false }: Props = $props();

	let time = $state(formatTime(new Date()));

	let clockTimer: ReturnType<typeof setInterval>;

	onMount(() => {
		clockTimer = setInterval(() => {
			time = formatTime(new Date());
		}, 1000);
	});

	onDestroy(() => {
		clearInterval(clockTimer);
	});

	const activeEncoders = $derived(
		encoderStatuses.filter((s) => s.status === 'streaming' || s.status === 'connecting').length
	);

	const encoderColor = $derived(
		activeEncoders === 0
			? 'text-primary-500'
			: encoderStatuses.some((s) => s.status === 'error')
				? 'text-red-500'
				: 'text-green-500'
	);

	const encoderCountText = $derived(m.status_bar_encoders_active({ count: activeEncoders }));

	const versionLabel = $derived(`v${version}`);
	const cpuText = $derived(
		cpuUsage === undefined ? null : m.status_bar_cpu_usage({ percent: Math.round(cpuUsage) })
	);

	function formatTime(date: Date): string {
		return date.toLocaleTimeString(getLocale(), { hour12: false });
	}
</script>

<div
	class="flex items-center border-t border-primary-800 bg-primary-950 px-4 py-1.5 text-xs text-primary-400 select-none"
>
	<div class="flex flex-1 items-center gap-4">
		<OnAirIndicator active={onAir} />
		<span class={encoderColor}>{encoderCountText}</span>
	</div>
	<div class="flex flex-1 justify-center">
		<span>
			<span translate="no">Streamline</span>
			{#if version}
				<span class="text-primary-600">&bull; </span>{versionLabel}
			{/if}
		</span>
	</div>
	<div class="flex flex-1 items-center justify-end gap-4">
		{#if cpuText}
			<span>{cpuText}</span>
		{/if}
		<span class="font-mono">{time}</span>
	</div>
</div>
