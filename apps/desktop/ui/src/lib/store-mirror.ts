import { SvelteMap, SvelteSet } from 'svelte/reactivity';
import type { LiveValue, StoreMessage } from './bindings';

export type StoreState = Record<string, unknown>;

export type StorePosition = Pick<StoreMessage, 'epoch' | 'seq'>;

/**
 * Whether this message comes right after `position`. A snapshot always does. Any other one has to
 * carry the same epoch and the next seq, as the Rust `StoreMirror` in the tests pins down.
 */
export const follows = (message: StoreMessage, position: StorePosition | undefined): boolean =>
	message.kind === 'snapshot' ||
	(position?.epoch === message.epoch && position.seq === (message.seq - 1) >>> 0);

/**
 * The webview's copy of the host store. A snapshot replaces everything.
 *
 * Every entry has a signal of its own, so a reader only runs again when an entry it read changed.
 * A reader of an entry that is not there only runs again when an entry comes or goes.
 */
export class StoreMirror {
	#position: StorePosition | undefined;
	#entries = new SvelteMap<string, StoreState>();
	/**
	 * The keys of `#entries`. Reading a key the map doesn't have follows the version of the whole map,
	 * which every new state changes. The version of a set changes only when a key comes or goes.
	 */
	#present = new SvelteSet<string>();

	/** False when the message does not follow the last one: subscribe again. */
	apply(message: StoreMessage): boolean {
		if (!follows(message, this.#position)) return false;
		this.#position = { epoch: message.epoch, seq: message.seq };
		if (message.kind === 'snapshot') {
			const received = new Map(
				message.entries.map((entry) => [
					key(entry.instance, entry.interface),
					entry.state as StoreState
				])
			);
			for (const entryKey of Array.from(this.#present)) {
				if (!received.has(entryKey)) this.#drop(entryKey);
			}
			for (const [entryKey, state] of received) this.#put(entryKey, state);
			return true;
		}
		const entryKey = key(message.instance, message.interface);
		if (message.kind === 'patch') {
			this.#put(entryKey, { ...this.#entries.get(entryKey), ...message.changes });
		} else if (message.kind === 'removed') {
			this.#drop(entryKey);
		}
		return true;
	}

	/**
	 * Sets the latest value of each live field. Live values carry no seq: the host sends them after
	 * all older messages, the one that announces their entry included. One for an entry the mirror
	 * doesn't have is therefore of an entry that is gone, and is dropped.
	 */
	applyLive(values: LiveValue[]) {
		for (const { instance, interface: storeInterface, field, value } of values) {
			const entryKey = key(instance, storeInterface);
			const entry = this.#entries.get(entryKey);
			if (entry) this.#put(entryKey, { ...entry, [field]: value });
		}
	}

	state(instance: string, storeInterface: string): StoreState | undefined {
		const entryKey = key(instance, storeInterface);
		return this.#present.has(entryKey) ? this.#entries.get(entryKey) : undefined;
	}

	/** The state of every instance of `storeInterface`. */
	instances(storeInterface: string): StoreState[] {
		// Not `[...this.#present]`: after about a thousand times WebKitGTK 2.52 takes the entries out of
		// the set without its iterator, and then the reader no longer follows the set.
		return Array.from(this.#present)
			.filter((entryKey) => entryKey.endsWith(`${SEPARATOR}${storeInterface}`))
			.map((entryKey) => this.#entries.get(entryKey) as StoreState);
	}

	#put(entryKey: string, state: StoreState) {
		this.#entries.set(entryKey, state);
		this.#present.add(entryKey);
	}

	#drop(entryKey: string) {
		this.#present.delete(entryKey);
		this.#entries.delete(entryKey);
	}
}

const SEPARATOR = '\u0000';
const key = (instance: string, storeInterface: string) =>
	`${instance}${SEPARATOR}${storeInterface}`;
