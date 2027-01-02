<script module lang="ts">
	/** The module id of a Local Output window in a layout. */
	export const LOCAL_OUTPUT_MODULE_ID = 'streamline.local-output';
</script>

<script lang="ts">
	import {
		AUDIO_DEVICES_INTERFACE,
		LOCAL_OUTPUT_INTERFACE,
		LocalOutput,
		readLocalOutputState,
		readOutputDevices,
		readPickFailure,
		type PickFailure
	} from '@streamline/module-local-output';
	import { hasAudioEngine } from '../lib/audio-clock';
	import { commands } from '../lib/bindings';
	import { orLast } from '../lib/last-state';
	import type { HostStore } from '../lib/store.svelte';

	/** `windowId` is also the instance of its output in the store. */
	let { windowId, store }: { windowId: string; store: HostStore } = $props();

	let pickFailure = $state<PickFailure | null>(null);

	const output = $derived.by(
		orLast(() => readLocalOutputState(store.state(windowId, LOCAL_OUTPUT_INTERFACE)))
	);
	const devices = $derived(
		readOutputDevices(store.state('audio-devices', AUDIO_DEVICES_INTERFACE))
	);
	const deviceId = $derived(output?.deviceId);
	const status = $derived(output?.status);

	// After a device change, an earlier failure is no longer the news. A new volume is no such change.
	$effect(() => {
		void status;
		void deviceId;
		pickFailure = null;
	});

	/** Rejects when the device did not open. */
	function pick(pickedId: string) {
		pickFailure = null;
		return commands.outputSelect(windowId, pickedId).catch((err) => {
			console.warn('the output device did not open', err);
			pickFailure = readPickFailure(err);
			throw err;
		});
	}

	function setVolume(volume: number) {
		commands
			.outputSetVolume(windowId, volume)
			.catch((err) => console.warn('cannot set the output volume', err));
	}
</script>

<LocalOutput
	{output}
	hasEngine={hasAudioEngine(store)}
	{devices}
	{pickFailure}
	onpick={pick}
	onvolume={setVolume}
/>
