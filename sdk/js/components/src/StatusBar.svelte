<script lang="ts" module>
	export interface EncoderStatus {
		status: 'idle' | 'connecting' | 'streaming' | 'error' | 'stopped';
	}

	export type HealthProblemKind =
		| 'lateBlocks'
		| 'deviceUnderruns'
		| 'encoderDropoutsPcm'
		| 'encoderDropoutsNet'
		| 'bufferingEvents';

	/** How many times one kind of thing went wrong in the last 60 seconds. */
	export interface HealthProblem {
		kind: HealthProblemKind;
		count: number;
	}
</script>

<script lang="ts">
	import { FontAwesomeIcon } from '@fortawesome/svelte-fontawesome';
	import { faTriangleExclamation } from '@fortawesome/free-solid-svg-icons';
	import { onMount, onDestroy } from 'svelte';
	import type { MasterLoudness } from './interfaces';
	import LoudnessTooltip from './LoudnessTooltip.svelte';
	import MasterLevel from './MasterLevel.svelte';
	import OnAirIndicator from './OnAirIndicator.svelte';
	import { getLocale } from './paraglide/runtime.js';
	import { m } from './paraglide/messages.js';

	/** The most a percentage shows, so a slot of three digits always fits it. */
	const MAX_PERCENT = 999;

	interface Props {
		version: string;
		/** Percent of all the cores that the whole process uses. */
		cpuUsage?: number;
		/** Percent of the audio time the render thread needs to render it. */
		renderLoad?: number;
		/** Linear level per channel, `[left, right]`. */
		masterLevel?: readonly [number, number];
		masterLoudness?: MasterLoudness;
		/** In LUFS. Nothing while no target is set. */
		loudnessTarget?: number;
		encoderStatuses?: EncoderStatus[];
		onAir?: boolean;
		/** Something went wrong in the last 60 seconds. */
		warning?: boolean;
		/** What it was, as far as the app saw it. */
		problems?: HealthProblem[];
	}
	let {
		version,
		cpuUsage,
		renderLoad,
		masterLevel = [0, 0],
		masterLoudness,
		loudnessTarget,
		encoderStatuses = [],
		onAir = false,
		warning = false,
		problems = []
	}: Props = $props();

	const tooltipId = $props.id();
	const loudnessId = `${tooltipId}-loudness`;

	let isOnLevel = $state(false);
	/** A click gives the level the focus too, and the tooltip has to go with the mouse then. */
	let hasKeyboardFocus = $state(false);
	const showsLoudness = $derived(isOnLevel || hasKeyboardFocus);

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

	const shownPercent = (percent: number) => Math.min(MAX_PERCENT, Math.round(percent));
	const cpuText = $derived(
		cpuUsage === undefined ? '' : m.status_bar_cpu_usage({ percent: shownPercent(cpuUsage) })
	);
	const loadText = $derived(
		renderLoad === undefined ? '' : m.status_bar_render_load({ percent: shownPercent(renderLoad) })
	);

	const problemMessages = {
		lateBlocks: m.status_bar_problem_late_blocks,
		deviceUnderruns: m.status_bar_problem_device_underruns,
		encoderDropoutsPcm: m.status_bar_problem_encoder_dropouts_pcm,
		encoderDropoutsNet: m.status_bar_problem_encoder_dropouts_net,
		bufferingEvents: m.status_bar_problem_buffering_events
	};

	function formatTime(date: Date): string {
		return date.toLocaleTimeString(getLocale(), { hour12: false });
	}
</script>

<!-- The hidden copy of the widest text keeps the room for it, so a value that changes length moves nothing. -->
{#snippet fixedWidth(name: string, text: string, widest: string, extraClasses = '')}
	<span
		data-slot={name}
		data-widest={widest}
		class="inline-block text-right tabular-nums before:invisible before:block before:h-0 before:overflow-hidden before:content-[attr(data-widest)] {extraClasses}"
	>
		{text}
	</span>
{/snippet}

<div
	data-slot="status-bar"
	class="flex items-center border-t border-primary-800 bg-primary-950 px-4 py-1.5 text-xs whitespace-nowrap text-primary-400 select-none"
>
	<div class="flex flex-1 items-center gap-4">
		<OnAirIndicator active={onAir} />
		<span data-slot="encoders" class={encoderColor}>{encoderCountText}</span>
	</div>
	<div class="flex flex-1 justify-center">
		<span data-slot="version">
			<span translate="no">Streamline</span>
			{#if version}
				<span class="text-primary-600">&bull; </span>{versionLabel}
			{/if}
		</span>
	</div>
	<div class="flex flex-1 items-center justify-end gap-4">
		<span data-slot="master-level" class="relative">
			<MasterLevel levels={masterLevel} />
			<!-- Over the thin bars, for the mouse and the keyboard. -->
			<button
				type="button"
				aria-label={m.status_bar_loudness()}
				aria-describedby={showsLoudness ? loudnessId : undefined}
				class="absolute inset-x-0 -inset-y-1.5 rounded-sm focus-visible:ring-2 focus-visible:ring-secondary-300 focus-visible:outline-none"
				onpointerenter={() => (isOnLevel = true)}
				onpointerleave={() => (isOnLevel = false)}
				onfocus={({ currentTarget }) =>
					(hasKeyboardFocus = currentTarget.matches(':focus-visible'))}
				onblur={() => (hasKeyboardFocus = false)}
			></button>
			{#if showsLoudness}
				<LoudnessTooltip id={loudnessId} loudness={masterLoudness} target={loudnessTarget} />
			{/if}
		</span>
		{@render fixedWidth('cpu', cpuText, m.status_bar_cpu_usage({ percent: MAX_PERCENT }))}
		{@render fixedWidth('load', loadText, m.status_bar_render_load({ percent: MAX_PERCENT }))}
		<span data-slot="warning" class="group relative inline-flex size-4 items-center justify-center">
			{#if warning}
				<button
					type="button"
					aria-label={m.status_bar_warning()}
					aria-describedby={tooltipId}
					class="peer rounded-sm text-warning-400 focus-visible:ring-2 focus-visible:ring-secondary-300 focus-visible:outline-none"
				>
					<FontAwesomeIcon icon={faTriangleExclamation} />
				</button>
				<div
					role="tooltip"
					id={tooltipId}
					class="pointer-events-none invisible absolute right-0 bottom-full z-10 mb-2 w-max max-w-80 rounded-sm border border-warning-700 bg-primary-900 px-3 py-2 text-left whitespace-normal text-primary-100 shadow-lg group-hover:visible peer-focus-visible:visible"
				>
					<p class="font-semibold text-warning-400">{m.status_bar_warning()}</p>
					{#if problems.length > 0}
						<ul class="mt-1 list-disc pl-4">
							{#each problems as problem (problem.kind)}
								<li>{problemMessages[problem.kind]({ count: problem.count })}</li>
							{/each}
						</ul>
					{/if}
				</div>
			{/if}
		</span>
		{@render fixedWidth('clock', time, '00:00:00', 'font-mono')}
	</div>
</div>
