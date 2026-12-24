import { SvelteMap } from 'svelte/reactivity';
import { m } from './paraglide/messages.js';
import { isEncoderError, type EncodersHost, type SavedEncoder } from './types';
import { startErrorText } from './words';

/**
 * What every Encoders window shows alike: the list of encoders and why a start failed. The app
 * makes one and gives it to all windows, so a change from one shows in the others. An open dialog,
 * the focus and the scroll stay with the window.
 */
export class EncodersState {
	readonly host: EncodersHost;
	encoders = $state<SavedEncoder[]>([]);
	/** The text of why an encoder did not start, by encoder id, until it starts or stops. */
	readonly startErrors = new SvelteMap<string, string>();
	#listsAsked = 0;
	#listsTaken = 0;

	constructor(host: EncodersHost) {
		this.host = host;
	}

	/** An answer older than the one already taken is dropped, so a slow list never undoes a newer one. */
	async reload() {
		const asked = ++this.#listsAsked;
		try {
			const listed = await this.host.list();
			if (asked < this.#listsTaken) return;
			this.#listsTaken = asked;
			this.encoders = listed;
		} catch (err) {
			console.warn('cannot list the encoders', err);
		}
	}

	async start(encoder: SavedEncoder) {
		this.startErrors.delete(encoder.encoderId);
		try {
			await this.host.start($state.snapshot(encoder));
		} catch (err) {
			const text = isEncoderError(err) ? startErrorText(err) : m.encoders_start_failed();
			this.startErrors.set(encoder.encoderId, text);
		}
	}

	async stop(encoderId: string) {
		this.startErrors.delete(encoderId);
		await this.host.stop(encoderId).catch((err) => console.warn('cannot stop', err));
	}

	/** The host stops it and removes its password, config and status. The list is read again either way. */
	async remove(encoderId: string) {
		try {
			await this.host.remove(encoderId);
		} catch (err) {
			console.warn('cannot delete the encoder', err);
		}
		await this.reload();
	}
}
