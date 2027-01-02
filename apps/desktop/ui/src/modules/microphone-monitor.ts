import { LOCAL_OUTPUT_INTERFACE } from '@streamline/module-local-output';
import type { Edge } from '../lib/bindings';
import type { HostStore } from '../lib/store.svelte';

/** The port of a microphone for what its DJ hears. */
const MONITOR_PORT = 'monitor';

/**
 * Why the user doesn't hear this microphone in the Local Output for it: that is `closed`, its device is
 * `missing`, or there is `none`. `null` while he can, and while the host hasn't connected the window yet.
 */
export function unheardIn(store: HostStore, windowId: string, picked: string | null) {
	const edges = store.state('routing', 'streamline:routing@1')?.edges as Edge[] | undefined;
	if (!edges?.some(({ from }) => from.node === windowId)) return null;
	const heardIn = edges.filter(({ from }) => from.node === windowId && from.port === MONITOR_PORT);
	if (heardIn.length === 0) return picked === null ? 'none' : 'closed';
	const outputs = heardIn.map(({ to }) => store.state(to.node, LOCAL_OUTPUT_INTERFACE));
	const isSilent = (output: (typeof outputs)[number]) =>
		output?.status === 'missing' || output?.status === 'none';
	return outputs.every(isSilent) ? 'missing' : null;
}
