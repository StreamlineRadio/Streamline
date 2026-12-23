<script module lang="ts">
	/** The module id of a Local Output window in a layout. */
	export const LOCAL_OUTPUT_MODULE_ID = 'streamline.local-output';
</script>

<script lang="ts">
	import {
		LOCAL_OUTPUT_INTERFACE,
		LocalOutput,
		readLocalOutputState,
		readPickFailure,
		type OutputDevice,
		type PickFailure
	} from '@streamline/module-local-output';
	import { untrack } from 'svelte';
	import { commands } from '../lib/bindings';
	import type { HostStore } from '../lib/store.svelte';

	/** Inc 1 has one output, which every Local Output window shows. */
	const LOCAL_OUTPUT_INSTANCE = 'local-output';

	let { store }: { store: HostStore } = $props();

	let devices = $state<OutputDevice[]>([]);
	let pickFailure = $state<PickFailure | null>(null);

	const output = $derived(
		readLocalOutputState(store.state(LOCAL_OUTPUT_INSTANCE, LOCAL_OUTPUT_INTERFACE))
	);
	const deviceId = $derived(output?.deviceId);
	const status = $derived(output?.status);

	function refresh() {
		if (!output) return;
		commands
			.outputDevices()
			.then((listed) => (devices = listed))
			.catch((err) => console.warn('cannot list the output devices', err));
	}

	// The host has new devices to list after a device change or a new audio host, and an earlier
	// failure is no longer the news. A new volume is neither.
	$effect(() => {
		if (status === undefined) return;
		void deviceId;
		untrack(() => {
			pickFailure = null;
			refresh();
		});
	});

	function pick(pickedId: string) {
		pickFailure = null;
		return commands.outputSelect(pickedId).catch((err) => {
			console.warn('the output device did not open', err);
			pickFailure = readPickFailure(err);
			throw err;
		});
	}

	function setVolume(volume: number) {
		commands
			.outputSetVolume(volume)
			.catch((err) => console.warn('cannot set the output volume', err));
	}
</script>

<LocalOutput
	{output}
	{devices}
	{pickFailure}
	onpick={pick}
	onvolume={setVolume}
	onrefresh={refresh}
/>
