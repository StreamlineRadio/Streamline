<script module lang="ts">
	/** The module id of a Local Output window in a layout. */
	export const LOCAL_OUTPUT_MODULE_ID = 'streamline.local-output';
</script>

<script lang="ts">
	import { LocalOutput } from '@streamline/module-local-output';
	import { onMount } from 'svelte';
	import { commands } from '../lib/bindings';
	import type { LocalOutputWindows } from './local-output-windows.svelte';

	/** `windows` is the same object in every Local Output window, so they all show the same. */
	let { windows }: { windows: LocalOutputWindows } = $props();

	// The devices may have changed since the list was read. The list is shared, so every window
	// that is open shows the new one.
	onMount(() => windows.refresh());

	function setVolume(volume: number) {
		commands
			.outputSetVolume(volume)
			.catch((err) => console.warn('cannot set the output volume', err));
	}
</script>

<LocalOutput
	output={windows.output}
	devices={windows.devices}
	pickFailure={windows.pickFailure}
	onpick={(deviceId) => windows.pick(deviceId)}
	onvolume={setVolume}
	onrefresh={() => windows.refresh()}
/>
