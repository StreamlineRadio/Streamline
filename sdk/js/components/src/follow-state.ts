import type { HostApi, InterfaceName, StateOf } from './host-api.js';

/**
 * Follows the state of every instance with this interface. The listener gets all of it by the id of
 * the instance, at the start and after every change. It is a new map each time, and what changed in
 * it is new too. Returns the function that stops it. For the events of an interface, use
 * `hostApi.state.subscribe`.
 *
 * The state of an interface of the app has its types. A field can be missing.
 */
export function followState<Name extends InterfaceName>(
	hostApi: HostApi,
	interfaceName: Name,
	listener: (states: ReadonlyMap<string, StateOf<Name>>) => void
): () => void;
/** For an interface of another plugin. `State` is what its maker says about it. Nothing checks it. */
export function followState<State extends object>(
	hostApi: HostApi,
	interfaceName: string,
	listener: (states: ReadonlyMap<string, Partial<State>>) => void
): () => void;
export function followState(
	hostApi: HostApi,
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
