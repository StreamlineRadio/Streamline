import type { LiveValue, StoreMessage } from './bindings';

export type StoreState = Record<string, unknown>;

/**
 * The webview's copy of the host store. A snapshot replaces everything. Any other message has to
 * carry the same epoch and the next seq, as the Rust `StoreMirror` in the tests pins down.
 */
export class StoreMirror {
	#position: { epoch: number; seq: number } | undefined;
	#entries = new Map<string, StoreState>();

	/** False when the message does not follow the last one: subscribe again. */
	apply(message: StoreMessage): boolean {
		if (message.kind === 'snapshot') {
			this.#position = { epoch: message.epoch, seq: message.seq };
			this.#entries = new Map(
				message.entries.map((entry) => [
					key(entry.instance, entry.interface),
					entry.state as StoreState
				])
			);
			return true;
		}
		const follows =
			this.#position?.epoch === message.epoch && this.#position.seq === (message.seq - 1) >>> 0;
		if (!follows) return false;
		this.#position = { epoch: message.epoch, seq: message.seq };
		const entryKey = key(message.instance, message.interface);
		if (message.kind === 'patch') {
			this.#entries.set(entryKey, { ...this.#entries.get(entryKey), ...message.changes });
		} else if (message.kind === 'removed') {
			this.#entries.delete(entryKey);
		}
		return true;
	}

	/**
	 * Sets the latest value of each live field. Live values carry no seq, so one for an entry the
	 * mirror doesn't have (not announced yet, or removed since) is dropped.
	 */
	applyLive(values: LiveValue[]) {
		for (const { instance, interface: storeInterface, field, value } of values) {
			const entryKey = key(instance, storeInterface);
			const entry = this.#entries.get(entryKey);
			if (entry) this.#entries.set(entryKey, { ...entry, [field]: value });
		}
	}

	state(instance: string, storeInterface: string): StoreState | undefined {
		return this.#entries.get(key(instance, storeInterface));
	}

	/** The state of every instance of `storeInterface`. */
	instances(storeInterface: string): StoreState[] {
		return [...this.#entries]
			.filter(([entryKey]) => entryKey.endsWith(`${SEPARATOR}${storeInterface}`))
			.map(([, state]) => state);
	}
}

const SEPARATOR = '\u0000';
const key = (instance: string, storeInterface: string) =>
	`${instance}${SEPARATOR}${storeInterface}`;
