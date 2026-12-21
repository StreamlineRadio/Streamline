import { Channel } from '@tauri-apps/api/core';
import { commands, type LiveValue, type StoreMessage } from './bindings';
import { StoreMirror, type StoreState } from './store-mirror';

type EventListener = (payload: unknown) => void;
type StateListener = (state: StoreState | undefined) => void;

/** The webview's reactive copy of the host store. */
export class HostStore {
	#mirror = new StoreMirror();
	#changes = $state(0);
	#listeners: { eventKey: string; listener: EventListener }[] = [];
	#stateListeners: { entryKey: string; listener: StateListener }[] = [];

	state(instance: string, storeInterface: string): StoreState | undefined {
		void this.#changes;
		return this.#mirror.state(instance, storeInterface);
	}

	instances(storeInterface: string): StoreState[] {
		void this.#changes;
		return this.#mirror.instances(storeInterface);
	}

	/** Returns the function that stops listening. */
	onEvent(instance: string, storeInterface: string, event: string, listener: EventListener) {
		const entry = { eventKey: key(instance, storeInterface, event), listener };
		this.#listeners.push(entry);
		return () => {
			this.#listeners = this.#listeners.filter((other) => other !== entry);
		};
	}

	/**
	 * Calls `listener` with the state of the entry as it is now, and again with its state after
	 * each message that changes it. `state()` only has the state after a whole batch of messages,
	 * so this is the way to see every state in between. Returns the function that stops listening.
	 */
	onState(instance: string, storeInterface: string, listener: StateListener) {
		const entry = { entryKey: key(instance, storeInterface, ''), listener };
		this.#stateListeners.push(entry);
		this.#tell(entry, this.#mirror.state(instance, storeInterface));
		return () => {
			this.#stateListeners = this.#stateListeners.filter((other) => other !== entry);
		};
	}

	/** Subscribes, and again after a gap or a new epoch, which replaces the subscription. */
	async connect() {
		const onMessage = new Channel<StoreMessage[]>();
		const onLive = new Channel<LiveValue[]>();
		onMessage.onmessage = (messages) => {
			const inSync = messages.every((message) => this.#apply(message));
			this.#changes++;
			const next = inSync ? commands.storeAck('messages') : this.connect();
			next.catch((err) => console.warn('the store stopped answering', err));
		};
		onLive.onmessage = (values) => {
			this.#mirror.applyLive(values);
			this.#changes++;
			commands.storeAck('live').catch((err) => console.warn('the store stopped answering', err));
		};
		await commands.storeSubscribe(onMessage, onLive);
	}

	#apply(message: StoreMessage): boolean {
		if (!this.#mirror.apply(message)) return false;
		if (message.kind === 'snapshot') {
			for (const { instance, interface: storeInterface } of message.entries) {
				this.#tellStateListeners(instance, storeInterface);
			}
		} else if (message.kind === 'patch') {
			this.#tellStateListeners(message.instance, message.interface);
		}
		if (message.kind === 'event') {
			const eventKey = key(message.instance, message.interface, message.event);
			for (const entry of this.#listeners) {
				if (entry.eventKey !== eventKey) continue;
				try {
					entry.listener(message.payload);
				} catch (err) {
					// A throw here would skip the acknowledgement, and the host would send no more.
					console.warn('a store listener threw', err);
				}
			}
		}
		return true;
	}

	#tellStateListeners(instance: string, storeInterface: string) {
		const entryKey = key(instance, storeInterface, '');
		const state = this.#mirror.state(instance, storeInterface);
		for (const entry of this.#stateListeners) {
			if (entry.entryKey === entryKey) this.#tell(entry, state);
		}
	}

	#tell({ listener }: { listener: StateListener }, state: StoreState | undefined) {
		try {
			listener(state);
		} catch (err) {
			// A throw here would skip the acknowledgement, and the host would send no more.
			console.warn('a store listener threw', err);
		}
	}
}

const key = (instance: string, storeInterface: string, event: string) =>
	`${instance}\u0000${storeInterface}\u0000${event}`;
