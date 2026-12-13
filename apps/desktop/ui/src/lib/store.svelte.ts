import { Channel } from '@tauri-apps/api/core';
import { commands, type LiveValue, type StoreMessage } from './bindings';
import { StoreMirror, type StoreState } from './store-mirror';

/** The webview's reactive copy of the host store. */
export class HostStore {
	#mirror = new StoreMirror();
	#changes = $state(0);

	state(instance: string, storeInterface: string): StoreState | undefined {
		void this.#changes;
		return this.#mirror.state(instance, storeInterface);
	}

	/** Subscribes, and again after a gap or a new epoch, which replaces the subscription. */
	async connect() {
		const onMessage = new Channel<StoreMessage[]>();
		const onLive = new Channel<LiveValue[]>();
		onMessage.onmessage = (messages) => {
			const inSync = messages.every((message) => this.#mirror.apply(message));
			this.#changes++;
			const next = inSync ? commands.storeAck('messages') : this.connect();
			next.catch((err) => console.warn('the store stopped answering', err));
		};
		// No live value is shown yet, but the host waits for each batch to be acknowledged.
		onLive.onmessage = () => {
			commands.storeAck('live').catch((err) => console.warn('the store stopped answering', err));
		};
		await commands.storeSubscribe(onMessage, onLive);
	}
}
