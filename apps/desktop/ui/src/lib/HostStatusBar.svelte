<script lang="ts">
	import type { MasterLoudness } from '@streamline/components/host-api';
	import {
		StatusBar,
		type EncoderStatus,
		type HealthProblem
	} from '@streamline/components/internal';
	import type { EncoderRunState } from './bindings';
	import { RecentProblems } from './health-problems';
	import type { HostStore } from './store.svelte';

	const ENCODER_INTERFACE = 'streamline:encoder@1';

	/** The host counts an encoder that reconnects after an outage as on air, so the bar counts it as active. */
	const STATUS_OF_RUN_STATE: Record<EncoderRunState, EncoderStatus['status']> = {
		connecting: 'connecting',
		live: 'streaming',
		reconnecting: 'connecting',
		failed: 'error',
		stopped: 'stopped'
	};

	let { store, version }: { store: HostStore; version: string } = $props();

	const onAir = $derived(store.state('host', 'streamline:on-air@1')?.active === true);
	const encoderStatuses = $derived(
		store
			.instances(ENCODER_INTERFACE)
			.map((encoder) => ({ status: STATUS_OF_RUN_STATE[encoder.state as EncoderRunState] }))
	);
	const health = $derived(store.state('host', 'streamline:health@1'));
	const masterRms = $derived(store.state('master', 'streamline:meters@1')?.rms);
	const masterLoudness = $derived(
		store.state('master', 'streamline:master@1')?.loudness as MasterLoudness | undefined
	);
	// The host stores 0 for no target.
	const loudnessTarget = $derived(
		(store.state('host', 'streamline:settings@1')?.['ui.loudnessTarget'] as number | undefined) ||
			undefined
	);

	const percent = (value: unknown) => (typeof value === 'number' ? value : undefined);
	const levels = (value: unknown): [number, number] =>
		Array.isArray(value) && value.length === 2 && value.every((level) => typeof level === 'number')
			? [value[0], value[1]]
			: [0, 0];

	const recentProblems = new RecentProblems();
	let problems = $state<HealthProblem[]>([]);
	$effect(() => {
		// Not Date.now(): the host's window runs on its own uptime, and the system clock can step.
		recentProblems.record(health, performance.now());
		problems = recentProblems.list();
	});
</script>

<StatusBar
	{version}
	{onAir}
	{encoderStatuses}
	cpuUsage={percent(health?.cpuPercent)}
	renderLoad={percent(health?.renderLoadPercent)}
	masterLevel={levels(masterRms)}
	{masterLoudness}
	{loudnessTarget}
	warning={health?.warning === true}
	{problems}
/>
