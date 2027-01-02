<script module lang="ts">
	/** The module id of a Microphone window in a layout. */
	export const MICROPHONE_MODULE_ID = 'streamline.microphone';
</script>

<script lang="ts">
	import {
		AUDIO_DEVICES_INTERFACE,
		MICROPHONE_INTERFACE,
		Microphone,
		readInputDevices,
		readMicrophoneChoices,
		readMicrophoneState,
		type MicrophoneChoices
	} from '@streamline/module-microphone';
	import { hasAudioEngine } from '../lib/audio-clock';
	import { commands, type ModuleInstance } from '../lib/bindings';
	import DbMeter from '../lib/DbMeter.svelte';
	import { orLast } from '../lib/last-state';
	import type { HostStore } from '../lib/store.svelte';
	import { parseSettings, type WindowSaves } from '../windows/window-settings';
	import { unheardIn } from './microphone-monitor';

	/** The id of the window is also the instance of its microphone in the store. */
	let {
		store,
		moduleWindow,
		saves
	}: { store: HostStore; moduleWindow: ModuleInstance; saves: WindowSaves } = $props();

	const windowId = $derived(moduleWindow.id);
	const microphone = $derived.by(
		orLast(() => readMicrophoneState(store.state(windowId, MICROPHONE_INTERFACE)))
	);
	const devices = $derived(readInputDevices(store.state('audio-devices', AUDIO_DEVICES_INTERFACE)));
	const choices = $derived(readMicrophoneChoices(parseSettings(moduleWindow.settingsJson)));

	function choose(changes: Partial<MicrophoneChoices>) {
		saves
			.saveSettings(changes)
			.catch((err) => console.warn('cannot keep what the user chose for a microphone', err));
	}

	/**
	 * The host may run two commands at once. Then the button could go up before it goes down, and the
	 * microphone would stay on air. So each one waits.
	 */
	let sent: Promise<unknown> = Promise.resolve();
	function send(command: () => Promise<unknown>) {
		sent = sent.then(command).catch((err) => console.warn('the microphone refused', err));
	}
</script>

<Microphone
	{microphone}
	{choices}
	hasEngine={hasAudioEngine(store)}
	{devices}
	unheard={unheardIn(store, windowId, choices.monitorOutput)}
	onchoose={choose}
	ontalk={(isDown) =>
		send(() =>
			isDown ? commands.microphonePttDown(windowId) : commands.microphonePttUp(windowId)
		)}
	onlock={(locked) => send(() => commands.microphoneLock(windowId, locked))}
>
	{#snippet meter()}
		<DbMeter peak={microphone?.level.peak ?? [0, 0]} rmsLevels={microphone?.level.rms ?? [0, 0]} />
	{/snippet}
</Microphone>
