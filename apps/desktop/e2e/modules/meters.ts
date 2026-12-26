/** The web UI of a module with meters, for `module-meters.e2e.ts`. */

import type { HostApi, HostError, StateSource } from '@streamline/components/host-api';

const refusals: string[] = [];
console.error = (_message: string, error: HostError) => refusals.push(error.kind);

export function mount(element: HTMLElement, hostApi: HostApi): void {
	element.innerHTML = `<style>
			#deck { position: absolute; left: 20px; top: 20px; width: 21px; height: 160px; }
			#list { position: absolute; left: 80px; top: 20px; width: 200px; height: 60px; overflow-y: auto; }
			#master { width: 160px; height: 21px; margin: 10px 0 300px; }
			#menu { position: absolute; left: 10px; top: 80px; width: 120px; height: 40px; background: rgb(1, 2, 250); }
		</style>
		<div id="deck"></div>
		<div id="list"><div id="master"></div></div>
		<div id="menu" hidden></div>`;
	const find = (selector: string) => element.querySelector<HTMLElement>(selector)!;
	const hideDeck = hostApi.showMeter(find('#deck'), {
		instance: 'deck-1',
		interface: 'streamline:deck@1'
	});
	hostApi.showMeter(find('#master'), { instance: 'master', interface: 'streamline:master@1' });

	/** More of them than there can be, and every one much larger than the page. */
	function flood(source: StateSource) {
		for (let i = 0; i < 100; i++) {
			const large = document.createElement('div');
			large.style.cssText =
				'position: fixed; left: -5000px; top: -5000px; width: 1e7px; height: 1e7px';
			element.append(large);
			hostApi.showMeter(large, source);
		}
	}

	window.addEventListener('message', ({ data }) => {
		if (data?.menu !== undefined) find('#menu').hidden = !data.menu;
		if (data?.scrollTo !== undefined) find('#list').scrollTop = data.scrollTo;
		if (data?.moveTo !== undefined) find('#deck').style.left = `${data.moveTo}px`;
		if (data?.hideDeck) hideDeck();
		if (data?.flood) flood(data.flood);
	});
	let presses = 0;
	window.addEventListener('pointerdown', () => presses++);
	setInterval(() => parent.postMessage({ shown: { refusals, presses } }, '*'), 50);
}
