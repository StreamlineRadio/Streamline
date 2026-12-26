import type { HostApi } from './host-api.js';

/**
 * Follows the state of every instance with this interface. The listener gets all of it by the id of
 * the instance, at the start and after every change. It is a new map each time, and what changed in
 * it is new too. Returns the function that stops it.
 *
 * `State` is what the description of the interface says. Nothing checks it, and a field can be
 * missing. For the events of an interface, use `hostApi.state.subscribe`.
 */
export function followState<State extends object = Record<string, unknown>>(
	hostApi: HostApi,
	interfaceName: string,
	listener: (states: ReadonlyMap<string, Partial<State>>) => void
): () => void {
	let states: ReadonlyMap<string, Partial<State>> = new Map();
	return hostApi.state.subscribe([interfaceName], (message) => {
		const next = new Map(states);
		switch (message.kind) {
			case 'snapshot':
				next.clear();
				for (const { instance, state } of message.entries) {
					next.set(instance, state as Partial<State>);
				}
				break;
			case 'patch':
			case 'live':
				next.set(message.instance, {
					...next.get(message.instance),
					...message.changes
				} as Partial<State>);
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
