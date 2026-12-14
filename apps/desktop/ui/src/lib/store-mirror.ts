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

	/** Live values only land in entries the sequenced messages created. */
	applyLive(values: LiveValue[]) {
		for (const live of values) {
			const entryKey = key(live.instance, live.interface);
			const entry = this.#entries.get(entryKey);
			if (entry) this.#entries.set(entryKey, { ...entry, [live.field]: live.value });
		}
	}

	state(instance: string, storeInterface: string): StoreState | undefined {
		return this.#entries.get(key(instance, storeInterface));
	}
}

const key = (instance: string, storeInterface: string) => `${instance}\u0000${storeInterface}`;
