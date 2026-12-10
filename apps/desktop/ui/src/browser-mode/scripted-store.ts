import type { LiveValue, StoreEntry, StoreMessage } from '../lib/bindings';

type EntryKey = { instance: string; interface: string };

export type ScriptStep = { atMs: number } & (
	| ({ kind: 'patch'; changes: Record<string, unknown> } & EntryKey)
	| ({ kind: 'removed' } & EntryKey)
	| ({ kind: 'event'; event: string; payload: unknown } & EntryKey)
	| { kind: 'live'; values: LiveValue[] }
);

/** The store's entries at the start, and the changes to play, each `atMs` after `play()`. */
export type StoreScript = { entries: StoreEntry[]; steps: ScriptStep[] };

export type ScriptedStore = ReturnType<typeof createScriptedStore>;

type Subscriber = {
	onMessage: (message: StoreMessage) => void;
	onLive: (values: LiveValue[]) => void;
};

const EPOCH = 1;

/**
 * Plays a script through the same snapshot, patch and live-value protocol as the host store
 * (CORE-15). A subscriber gets a snapshot of the state so far, then every change after it.
 */
export function createScriptedStore(script: StoreScript) {
	const entries = new Map<string, StoreEntry>(
		structuredClone(script.entries).map((entry) => [entryId(entry), entry])
	);
	const subscribers: Subscriber[] = [];
	let seq = 0;

	function send(message: StoreMessage) {
		for (const subscriber of subscribers) subscriber.onMessage(message);
	}

	function apply(step: ScriptStep) {
		if (step.kind === 'live') {
			for (const subscriber of subscribers) subscriber.onLive(step.values);
			return;
		}
		seq += 1;
		const { instance, interface: interfaceName } = step;
		const id = entryId(step);
		if (step.kind === 'patch') {
			const entry = entries.get(id) ?? { instance, interface: interfaceName, state: {} };
			entries.set(id, { ...entry, state: { ...entry.state, ...step.changes } });
			send({
				kind: 'patch',
				epoch: EPOCH,
				seq,
				instance,
				interface: interfaceName,
				changes: step.changes
			});
		} else if (step.kind === 'removed') {
			entries.delete(id);
			send({ kind: 'removed', epoch: EPOCH, seq, instance, interface: interfaceName });
		} else {
			send({
				kind: 'event',
				epoch: EPOCH,
				seq,
				instance,
				interface: interfaceName,
				event: step.event,
				payload: step.payload
			});
		}
	}

	return {
		subscribe(onMessage: Subscriber['onMessage'], onLive: Subscriber['onLive']) {
			onMessage({
				kind: 'snapshot',
				epoch: EPOCH,
				seq,
				entries: structuredClone([...entries.values()])
			});
			subscribers.push({ onMessage, onLive });
		},
		play() {
			for (const step of script.steps) setTimeout(() => apply(step), step.atMs);
		}
	};
}

function entryId(entry: EntryKey): string {
	return `${entry.instance}\n${entry.interface}`;
}
