/** The web UI of a module with a list of songs, as a queue has one, for `song-drag.e2e.ts`. */

import type { HostApi, HostError } from '@streamline/components/host-api';

const errors: string[] = [];
console.error = (_message: string, error: HostError) => errors.push(error.kind);

export function mount(element: HTMLElement, hostApi: HostApi): void {
	element.innerHTML = `<style>
			#module { position: absolute; inset: 0; margin: 0; color: var(--color-primary-100); }
			ul { height: 100%; margin: 0; padding: 0; list-style: none; box-sizing: border-box; border: 2px solid transparent; }
			ul.over { border-color: var(--color-secondary-500); }
			li { height: 24px; user-select: none; }
			select { position: absolute; left: 200px; top: 4px; width: 80px; }
		</style><ul></ul>
		<select><option>one</option><option>two</option><option>three</option></select>`;
	const list = element.querySelector('ul')!;
	/** Every kind of message about a drag, without those that only say that it is still there. */
	const heard: string[] = [];
	let lastDrop: object | null = null;
	let isOver = false;

	function add(songId: string) {
		const row = document.createElement('li');
		row.dataset.songId = songId;
		row.textContent = `Song ${songId.slice(0, 6)}`;
		list.append(row);
	}

	hostApi.takeSongs((drag) => {
		if (drag.kind !== 'over' || !isOver) heard.push(drag.kind);
		isOver = drag.kind === 'over';
		list.classList.toggle('over', isOver);
		if (drag.kind !== 'dropped') return;
		lastDrop = drag;
		drag.songIds.forEach(add);
	});
	hostApi.dragSongs(list, (pressed) => {
		const row = pressed.closest<HTMLElement>('[data-song-id]');
		return row ? [row.dataset.songId!] : [];
	});

	/** What a page can do without the user: events that look like a press, and a drag to `x`, `y`. */
	function pretendToDrag(x: number, y: number) {
		const at = { bubbles: true, isPrimary: true, clientX: 10, clientY: 10 };
		list.querySelector('li')!.dispatchEvent(new PointerEvent('pointerdown', at));
		for (const type of ['pointermove', 'pointerup']) {
			window.dispatchEvent(new PointerEvent(type, { ...at, clientX: x, clientY: y }));
		}
	}
	window.addEventListener('message', ({ data }) => {
		if (data?.pretendTo) pretendToDrag(data.pretendTo.x, data.pretendTo.y);
		if (data?.add) add(data.add);
		if (data?.lieAboutShift)
			Object.defineProperty(MouseEvent.prototype, 'shiftKey', { value: true });
	});

	setInterval(() => {
		const songIds = [...list.querySelectorAll('li')].map((row) => row.dataset.songId);
		parent.postMessage({ shown: { songIds, heard, lastDrop, errors } }, '*');
	}, 50);
}
