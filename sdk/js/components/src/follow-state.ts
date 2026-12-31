import type { HostApi, InterfaceName, KnownName, StateOf } from './host-api.js';
import type { AppInterfaces } from './interfaces.js';

/**
 * Follows the state of every instance with this interface. The listener gets all of it by the id of
 * the instance, at the start and after every change. It is a new map each time, and what changed in
 * it is new too. Returns the function that stops it. For the events of an interface, use
 * `hostApi.state.subscribe`.
 *
 * The state of an interface of the app has its types. For one of another plugin, give the type that
 * the listener takes. Nothing checks that one. A field can always be missing.
 */
export function followState<
	Name extends InterfaceName,
	State extends object = Record<string, unknown>
>(
	hostApi: Pick<HostApi, 'state'>,
	interfaceName: KnownName<Name>,
	listener: (
		states: ReadonlyMap<string, Name extends keyof AppInterfaces ? StateOf<Name> : Partial<State>>
	) => void
): () => void;
export function followState(
	hostApi: Pick<HostApi, 'state'>,
	interfaceName: string,
	listener: (states: ReadonlyMap<string, Record<string, unknown>>) => void
): () => void {
	let states: ReadonlyMap<string, Record<string, unknown>> = new Map();
	return hostApi.state.subscribe([interfaceName], (message) => {
		const next = new Map(states);
		switch (message.kind) {
			case 'snapshot':
				next.clear();
				for (const { instance, state } of message.entries) next.set(instance, state);
				break;
			case 'patch':
			case 'live':
				next.set(message.instance, { ...next.get(message.instance), ...message.changes });
				break;
			case 'removed':
				next.delete(message.instance);
				break;
			default:
				return;
		}
		states = next;
		listener(states);
	});
}
