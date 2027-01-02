<script module lang="ts">
	/** In pixels. Everything fits in it at the normal size of the dialog. */
	export const MICROPHONE_SETTINGS_HEIGHT = 440;
</script>

<script lang="ts">
	import {
		MICROPHONE_INTERFACE,
		MicrophoneSettings,
		readMicrophoneChoices,
		readMicrophoneState,
		type LocalOutputWindow,
		type MicrophoneChoices
	} from '@streamline/module-microphone';
	import type { ModuleInstance } from '../lib/bindings';
	import { orLast } from '../lib/last-state';
	import type { HostStore } from '../lib/store.svelte';
	import { parseSettings, type PageSettings, type WindowSaves } from '../windows/window-settings';

	let {
		store,
		moduleWindow,
		settings,
		saves,
		localOutputs
	}: {
		store: HostStore;
		moduleWindow: ModuleInstance;
		settings: PageSettings;
		saves: WindowSaves;
		localOutputs: LocalOutputWindow[];
	} = $props();

	const microphone = $derived.by(
		orLast(() => readMicrophoneState(store.state(moduleWindow.id, MICROPHONE_INTERFACE)))
	);
	const choices = $derived(readMicrophoneChoices(parseSettings(moduleWindow.settingsJson)));

	async function save(changes: Partial<MicrophoneChoices>) {
		if (Object.keys(changes).length > 0) await saves.saveSettings(changes);
		close();
	}

	function close() {
		settings.setUnsaved(false);
		settings.close();
	}
</script>

<MicrophoneSettings
	{choices}
	channelCount={microphone?.channelCount ?? null}
	{localOutputs}
	onunsaved={settings.setUnsaved}
	onsave={save}
	oncancel={close}
/>
