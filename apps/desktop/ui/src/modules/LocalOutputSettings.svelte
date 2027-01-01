<script module lang="ts">
	/** In pixels. Everything fits in it at the smallest size of a window too. */
	export const LOCAL_OUTPUT_SETTINGS_HEIGHT = 232;
</script>

<script lang="ts">
	import {
		DelaySettings,
		LOCAL_OUTPUT_INTERFACE,
		readLocalOutputState
	} from '@streamline/module-local-output';
	import { onDestroy } from 'svelte';
	import { commands, LONGEST_OUTPUT_DELAY_MS } from '../lib/bindings';
	import { orLast } from '../lib/last-state';
	import type { HostStore } from '../lib/store.svelte';
	import type { PageSettings } from '../windows/window-settings';

	let {
		windowId,
		store,
		settings
	}: { windowId: string; store: HostStore; settings: PageSettings } = $props();

	const output = $derived.by(
		orLast(() => readLocalOutputState(store.state(windowId, LOCAL_OUTPUT_INTERFACE)))
	);

	/** The host may run two commands at once, and then the older delay could stay. So each one waits. */
	let sent: Promise<unknown> = Promise.resolve();
	function send(command: () => Promise<unknown>) {
		const answer = sent.then(command);
		sent = answer.catch((err) => console.warn('cannot set the output delay', err));
		return answer;
	}

	/** `null` plays at the saved delay again. */
	function tryDelay(delayMs: number | null) {
		send(() => commands.outputTryDelay(windowId, delayMs)).catch(() => {});
	}

	async function save(delayMs: number) {
		await send(() => commands.outputSetDelay(windowId, delayMs));
		close();
	}

	function close() {
		settings.setUnsaved(false);
		settings.close();
	}

	onDestroy(() => tryDelay(null));
</script>

<DelaySettings
	savedMs={output?.delayMs}
	longestMs={LONGEST_OUTPUT_DELAY_MS}
	ontry={tryDelay}
	onunsaved={settings.setUnsaved}
	onsave={save}
	oncancel={close}
/>
