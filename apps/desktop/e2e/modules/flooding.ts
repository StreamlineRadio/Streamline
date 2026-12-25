/**
 * The web UI of a module that gets in the way of the app when the page around it says so, for
 * `module-floods.e2e.ts`. Everything it does has an end, so that a test that fails doesn't take the
 * computer down.
 */

const LONGEST_LOOP_MS = 25_000;
const REQUESTS = 60_000;
const REQUESTS_AT_ONCE = 2_000;
const MEGABYTES = 700;
const MEGABYTES_AT_ONCE = 50;

const kept: Uint8Array[] = [];

const floods: Record<string, () => void> = {
	'a loop': () => {
		const end = performance.now() + LONGEST_LOOP_MS;
		while (performance.now() < end);
	},
	requests: () => {
		let sent = 0;
		const send = () => {
			for (let i = 0; i < REQUESTS_AT_ONCE; i++, sent++) {
				fetch(new URL(`missing-${sent}`, import.meta.url)).catch(() => {});
			}
			if (sent < REQUESTS) setTimeout(send);
		};
		send();
	},
	memory: () => {
		const grow = () => {
			kept.push(new Uint8Array(MEGABYTES_AT_ONCE * 1_000_000).fill(1));
			if (kept.length * MEGABYTES_AT_ONCE < MEGABYTES) setTimeout(grow, 200);
		};
		grow();
	}
};

window.addEventListener('message', ({ data }) => floods[data as string]?.());
document.querySelector('#module')!.textContent = 'ready to flood';
setInterval(() => parent.postMessage({ beat: performance.now() }, '*'), 50);
