/**
 * The web UI of a module that gets in the way of the app when the page around it says so, for
 * `module-floods.e2e.ts`. Everything it does has an end, so that a test that fails doesn't take the
 * computer down.
 */

const LONGEST_LOOP_MS = 25_000;
const LONGEST_SERIES_MS = 60_000;
const REQUESTS = 60_000;
const REQUESTS_AT_ONCE = 2_000;
const MEGABYTES = 700;
const MEGABYTES_AT_ONCE = 50;

const kept: Uint8Array[] = [];

const loop = () => {
	const end = performance.now() + LONGEST_LOOP_MS;
	while (performance.now() < end);
};

const floods: Record<string, () => void> = {
	'a loop': loop,
	/** Nothing wakes the page after WebKit cuts the loop off. */
	'a loop, and nothing after it': async () => {
		clearInterval(beats);
		await null;
		loop();
	},
	/** WebKit cuts a script off after 5 seconds, and the timer goes on. */
	'a loop after every cut': () => {
		const end = performance.now() + LONGEST_SERIES_MS;
		const timer = setInterval(async () => {
			if (performance.now() > end) clearInterval(timer);
			await null;
			loop();
		}, 10);
	},
	'a loop after it asked for the page of another module': () => {
		location.href = new URL('/com.example.calm/', import.meta.url).href;
		window.stop();
		loop();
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
const beats = setInterval(() => parent.postMessage({ beat: performance.now() }, '*'), 50);

export function mount(): void {}
