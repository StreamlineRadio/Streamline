/** The web UI of a module that does with `hostApi` what `host-api.e2e.ts` asks, and shows the state. */

import type { HostApi, HostError } from '@streamline/components/host-api';

const DECK_INTERFACE = 'streamline:deck@1';
/** Not for modules, so the types refuse the name itself. */
const SETTINGS_INTERFACE: string = 'streamline:settings@1';

const errors: string[] = [];
console.error = (_message: string, error: HostError) => errors.push(error.kind);

/** The size of the picture as the page shows it. */
async function showCover(hostApi: HostApi, songId: string) {
	const cover = await hostApi.coverArt(songId, 64);
	if (!cover) return null;
	const image = Object.assign(new Image(), { src: URL.createObjectURL(cover) });
	await image.decode();
	return { type: cover.type, width: image.naturalWidth, height: image.naturalHeight };
}

export function mount(element: HTMLElement, hostApi: HostApi): void {
	const decks: Record<string, Record<string, unknown>> = {};
	const kinds = new Set<string>();
	hostApi.state.subscribe([DECK_INTERFACE], (message) => {
		kinds.add(message.kind);
		if (message.kind === 'snapshot') {
			for (const { instance, state } of message.entries) decks[instance] = { ...state };
		} else if (message.kind === 'patch' || message.kind === 'live') {
			decks[message.instance] = { ...decks[message.instance], ...message.changes };
		}
	});
	hostApi.state.subscribe([SETTINGS_INTERFACE], () => {});

	const closeToasts: (() => void)[] = [];
	const actions: Record<string, (...args: never[]) => unknown> = {
		rpc: (deck: string, interfaceName: string, command: string, payload?: object) =>
			hostApi.rpc(deck, interfaceName, command, payload),
		seekInOrder: (deck: string, places: number[]) =>
			Promise.all(places.map((seconds) => hostApi.rpc(deck, DECK_INTERFACE, 'seek', { seconds }))),
		/** Has the deck play this many frames from now, and gives the frame that it does so in. */
		playIn: async (deck: string, frames: number) => {
			const frame = (await hostApi.engine.now()) + frames;
			return { frame, plan: await hostApi.rpc(deck, DECK_INTERFACE, 'playAt', { frame }) };
		},
		showCover: (songId: string) => showCover(hostApi, songId),
		showToast: (toast: Parameters<HostApi['showToast']>[0]) => {
			closeToasts.push(hostApi.showToast(toast));
		},
		closeToasts: () => closeToasts.splice(0).forEach((close) => close())
	};
	const answers: Record<string, unknown> = {};
	window.addEventListener('message', async ({ data }) => {
		const { id, action, args } = data ?? {};
		if (!Object.hasOwn(actions, action)) return;
		try {
			answers[id] = { value: (await actions[action](...(args as never[]))) ?? null };
		} catch (err) {
			answers[id] = { error: { ...(err as HostError) } };
		}
	});

	element.textContent = 'remote';
	setInterval(() => {
		const { instanceId } = hostApi;
		parent.postMessage({ shown: { instanceId, decks, kinds: [...kinds], errors, answers } }, '*');
	}, 50);
}
