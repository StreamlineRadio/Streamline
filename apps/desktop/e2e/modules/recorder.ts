/**
 * The web UI of a module that keeps what the interfaces of the app send it, and sends them commands,
 * for `interface-types.e2e.ts`.
 */

import type { HostApi, HostError, InterfaceName } from '@streamline/components/host-api';

const INTERFACES: InterfaceName[] = [
	'streamline:deck@1',
	'streamline:library@1',
	'streamline:master@1',
	'streamline:now-playing-source@1'
];

interface Instance {
	interface: string;
	/** All of it, as it is now. */
	state: Record<string, unknown>;
	/** Every change that was no live one. */
	changes: object[];
}

export function mount(element: HTMLElement, hostApi: HostApi): void {
	element.textContent = 'recorder';
	const instances: Record<string, Instance> = {};
	const events: { interface: string; event: string; payload: unknown }[] = [];
	const answers: Record<number, { value: unknown } | { refused: HostError }> = {};

	function change(instance: string, name: string, changes: object, isLive: boolean) {
		const entry = (instances[`${instance} ${name}`] ??= {
			interface: name,
			state: {},
			changes: []
		});
		Object.assign(entry.state, changes);
		if (!isLive) entry.changes.push(changes);
	}

	hostApi.state.subscribe(INTERFACES, (message) => {
		if (message.kind === 'snapshot') {
			for (const entry of message.entries) {
				change(entry.instance, entry.interface, entry.state, false);
			}
		} else if (message.kind === 'patch' || message.kind === 'live') {
			change(message.instance, message.interface, message.changes, message.kind === 'live');
		} else if (message.kind === 'event') {
			const { interface: interfaceName, event, payload } = message;
			events.push({ interface: interfaceName, event, payload });
		}
	});

	window.addEventListener('message', async ({ data }) => {
		if (!data?.command) return;
		const { id, instance, interfaceName, command, payload } = data;
		try {
			answers[id] = { value: await hostApi.rpc(instance, interfaceName, command, payload) };
		} catch (err) {
			answers[id] = { refused: { ...(err as HostError) } };
		}
	});
	setInterval(() => parent.postMessage({ shown: { instances, events, answers } }, '*'), 50);
}
