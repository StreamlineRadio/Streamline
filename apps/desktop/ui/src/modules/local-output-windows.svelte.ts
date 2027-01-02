import {
	AUDIO_DEVICES_INTERFACE,
	LOCAL_OUTPUT_INTERFACE,
	readLocalOutputState,
	readOutputDevices,
	readPickFailure,
	type LocalOutputState,
	type OutputDevice,
	type PickFailure
} from '@streamline/module-local-output';
import { commands } from '../lib/bindings';
import type { HostStore } from '../lib/store.svelte';

/** Inc 1 has one output, which every Local Output window shows. */
const LOCAL_OUTPUT_INSTANCE = 'local-output';
const AUDIO_DEVICES_INSTANCE = 'audio-devices';

/**
 * What every Local Output window shows alike: the output, the devices of the audio host and why
 * the last pick failed. The app makes one and gives it to all windows, so a change from one shows
 * in the others.
 */
export class LocalOutputWindows {
	pickFailure = $state<PickFailure | null>(null);
	/** `undefined` while the app has no audio engine. */
	readonly output: LocalOutputState | undefined;
	readonly devices: OutputDevice[];
	#deviceId: string | null | undefined;
	#status: LocalOutputState['status'] | undefined;
	#stopWatching: () => void;

	constructor(store: HostStore) {
		this.output = $derived(
			readLocalOutputState(store.state(LOCAL_OUTPUT_INSTANCE, LOCAL_OUTPUT_INTERFACE))
		);
		this.devices = $derived(
			readOutputDevices(store.state(AUDIO_DEVICES_INSTANCE, AUDIO_DEVICES_INTERFACE))
		);
		this.#deviceId = $derived(this.output?.deviceId);
		this.#status = $derived(this.output?.status);
		// After a device change, an earlier failure is no longer the news. A new volume is no such
		// change.
		this.#stopWatching = $effect.root(() => {
			$effect(() => {
				void this.#status;
				void this.#deviceId;
				this.pickFailure = null;
			});
		});
	}

	destroy() {
		this.#stopWatching();
	}

	/** Rejects when the device did not open. */
	pick(deviceId: string) {
		this.pickFailure = null;
		return commands.outputSelect(deviceId).catch((err) => {
			console.warn('the output device did not open', err);
			this.pickFailure = readPickFailure(err);
			throw err;
		});
	}
}
