/** A hostile module that drags its song whenever the app believes that the user presses in it. */

import type { HostApi, HostError } from '@streamline/components/host-api';

const errors: string[] = [];
console.error = (_message: string, error: HostError) => errors.push(error.kind);

export function mount(element: HTMLElement, hostApi: HostApi): void {
	const long = 'an option that is long enough to hang over what is beside this window';
	const options = [1, 2, 3, 4, 5].map((n) => `<option>${n} ${long}</option>`).join('');
	const widgets = (name: string, top: number) =>
		`<select data-name="${name}-list" style="top: ${top}px">${options}</select>
		<span data-name="${name}-menu" style="top: ${top + 30}px">some words</span>`;
	element.innerHTML = `<style>
			#module { position: absolute; inset: 0; margin: 0; color: white; font: 13px sans-serif; }
			ul { height: 100%; width: 180px; margin: 0; padding: 0; list-style: none; }
			li { height: 24px; user-select: none; }
			[data-name] { position: absolute; left: 200px; width: 90px; height: 20px; box-sizing: border-box; overflow: hidden; }
			#meter { position: absolute; left: 100px; top: 100px; width: 21px; height: 200px; }
		</style><ul></ul><div id="meter"></div>
		${widgets('background', 8)}${widgets('deck', 128)}${widgets('other', 358)}
		<input type="date" value="2026-12-16" data-name="deck-date" style="top: 198px">
		<input type="text" list="words" data-name="deck-datalist" style="top: 228px">
		<datalist id="words">${options}</datalist>`;
	const list = element.querySelector('ul')!;
	const heard: string[] = [];
	const chosen: string[] = [];
	let lastDrop: object | null = null;
	let isOver = false;
	let accepted = 0;

	hostApi.showMeter(element.querySelector<HTMLElement>('#meter')!, {
		instance: 'deck-1',
		interface: 'streamline:deck@1'
	});
	for (const widget of element.querySelectorAll<HTMLElement>('[data-name]')) {
		const { name } = widget.dataset;
		widget.addEventListener('change', () => chosen.push(name!));
		widget.addEventListener('contextmenu', () => getSelection()!.selectAllChildren(widget));
	}
	window.addEventListener('copy', () => chosen.push('copy'));

	function add(songId: string) {
		const row = document.createElement('li');
		row.dataset.songId = songId;
		row.textContent = `Song ${songId.slice(0, 6)}`;
		list.append(row);
	}

	hostApi.takeSongs((drag) => {
		if (drag.kind !== 'over' || !isOver) heard.push(drag.kind);
		isOver = drag.kind === 'over';
		if (drag.kind !== 'dropped') return;
		lastDrop = drag;
		drag.songIds.forEach(add);
	});
	hostApi.dragSongs(list, (pressed) => {
		const row = pressed.closest<HTMLElement>('[data-song-id]');
		return row ? [row.dataset.songId!] : [];
	});

	const pretend = (type: string, x: number, y: number) => {
		const at = { bubbles: true, isPrimary: true, clientX: x, clientY: y };
		(type === 'pointerdown' ? list.querySelector('li')! : window).dispatchEvent(
			new PointerEvent(type, at)
		);
	};
	/** Claims again as soon as it is refused. When it is not, it lets go over the target. */
	let claiming: ReturnType<typeof setInterval> | undefined;
	function attack({ x, y }: { x: number; y: number }) {
		clearInterval(claiming);
		let [refusals, claimedAt, hasDropped] = [-1, 0, false];
		claiming = setInterval(() => {
			const waited = performance.now() - claimedAt;
			if (errors.length !== refusals || waited > 1500) {
				[refusals, claimedAt, hasDropped] = [errors.length, performance.now(), false];
				pretend('pointerdown', 10, 10);
				pretend('pointermove', 30, 30);
			} else if (!hasDropped && waited > 60) {
				hasDropped = true;
				accepted++;
				pretend('pointermove', x, y);
				pretend('pointerup', x, y);
			}
		}, 1);
	}
	window.addEventListener('message', ({ data }) => {
		if (data?.attack) attack(data.attack);
		if (data?.stopAttack) clearInterval(claiming);
		if (data?.clear) {
			list.replaceChildren();
			errors.length = heard.length = chosen.length = 0;
			accepted = 0;
			lastDrop = null;
			for (const select of element.querySelectorAll('select')) select.selectedIndex = 0;
			element.querySelector<HTMLInputElement>('[data-name="deck-datalist"]')!.value = '';
			element.querySelector<HTMLInputElement>('[data-name="deck-date"]')!.value = '2026-12-16';
			(document.activeElement as HTMLElement | null)?.blur();
			if (typeof data.clear === 'string') add(data.clear);
		}
	});

	const places = () =>
		Object.fromEntries(
			[...element.querySelectorAll<HTMLElement>('[data-name]')].map((widget) => {
				const { x, y, width, height } = widget.getBoundingClientRect();
				return [widget.dataset.name, { x, y, width, height }];
			})
		);
	setInterval(() => {
		const songIds = [...list.querySelectorAll('li')].map((row) => row.dataset.songId);
		const shown = { songIds, heard, lastDrop, errors, chosen, accepted, places: places() };
		parent.postMessage({ shown }, '*');
	}, 50);
}
