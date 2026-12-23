import {
	LOCAL_OUTPUT_INTERFACE,
	readLocalOutputState,
	readPickFailure,
	type LocalOutputState,
	type OutputDevice,
	type PickFailure
} from '@streamline/module-local-output';
import { untrack } from 'svelte';
import { commands } from '../lib/bindings';
import type { HostStore } from '../lib/store.svelte';

/** Inc 1 has one output, which every Local Output window shows. */
const LOCAL_OUTPUT_INSTANCE = 'local-output';

/**
 * What every Local Output window shows alike: the output, the devices of the audio host and why
 * the last pick failed. The app makes one and gives it to all windows, so a change from one shows
 * in the others, and a device change lists the devices once.
 */
export class LocalOutputWindows {
	devices = $state<OutputDevice[]>([]);
	pickFailure = $state<PickFailure | null>(null);
	/** `undefined` while the app has no audio engine. */
	readonly output: LocalOutputState | undefined;
	#deviceId: string | null | undefined;
	#status: LocalOutputState['status'] | undefined;
	#devicesAsked = 0;
	#devicesTaken = 0;
	#stopWatching: () => void;

	constructor(store: HostStore) {
		this.output = $derived(
			readLocalOutputState(store.state(LOCAL_OUTPUT_INSTANCE, LOCAL_OUTPUT_INTERFACE))
		);
		this.#deviceId = $derived(this.output?.deviceId);
		this.#status = $derived(this.output?.status);
		// The host has new devices to list after a device change or a new audio host, and an
		// earlier failure is no longer the news. A new volume is neither.
		this.#stopWatching = $effect.root(() => {
			$effect(() => {
				if (this.#status === undefined) return;
				void this.#deviceId;
				untrack(() => {
					this.pickFailure = null;
					this.refresh();
				});
			});
		});
	}

	destroy() {
		this.#stopWatching();
	}

	/** An answer older than the one already taken is dropped, so a slow list never undoes a newer one. */
	refresh() {
		if (!this.output) return;
		const asked = ++this.#devicesAsked;
		commands
			.outputDevices()
			.then((listed) => {
				if (asked < this.#devicesTaken) return;
				this.#devicesTaken = asked;
				this.devices = listed;
			})
			.catch((err) => console.warn('cannot list the output devices', err));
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
