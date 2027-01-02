import { SvelteMap, SvelteSet } from 'svelte/reactivity';
import { m } from './paraglide/messages.js';
import {
	isEncoderError,
	type EncodersHost,
	type EnteredPassword,
	type SavedEncoder
} from './types';
import { startErrorText } from './words';

/**
 * What every Encoders window shows alike: the list of encoders and why a start failed. The app
 * makes one and gives it to all windows, so a change from one shows in the others. An open dialog,
 * the focus and the scroll stay with the window.
 */
export class EncodersState {
	readonly host: EncodersHost;
	encoders = $state<SavedEncoder[]>([]);
	/** Whether the host has answered yet. Until then it isn't known that there are no encoders. */
	hasAnswer = $state(false);
	/** The text of why an encoder did not start, by encoder id, until it starts or stops. */
	readonly startErrors = new SvelteMap<string, string>();
	/** The ids of the encoders that did not start for want of a password, until they start. */
	readonly awaitingPassword = new SvelteSet<string>();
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
		} finally {
			this.hasAnswer = true;
		}
	}

	/**
	 * `entered` is what the user entered for it: it goes to the host, and nothing keeps it here.
	 * Resolves to whether the user has to enter one first, so the window that asked for the start can
	 * ask for it. The list is read again by then, because the question names the server that gets the
	 * password.
	 */
	async start(encoder: SavedEncoder, entered?: EnteredPassword): Promise<boolean> {
		this.startErrors.delete(encoder.encoderId);
		try {
			const started = await this.host.start(encoder.encoderId, entered);
			if (started) this.awaitingPassword.delete(encoder.encoderId);
		} catch (err) {
			if (isEncoderError(err) && err.kind === 'noPassword') {
				await this.reload();
				this.awaitingPassword.add(encoder.encoderId);
				return true;
			}
			const text = isEncoderError(err) ? startErrorText(err) : m.encoders_start_failed();
			this.startErrors.set(encoder.encoderId, text);
		}
		return false;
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
