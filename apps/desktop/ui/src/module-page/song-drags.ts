import type { SongDragPoint } from '@streamline/components';
import { isTextField } from '../lib/key-capture';
import type { PageQuestion } from './port-messages';

/** How far the pointer goes before a press is a drag. The Library has the same. */
export const DRAG_THRESHOLD = 4;

/** The window around the page. */
interface Host {
	tell(question: PageQuestion): void;
	ask(question: PageQuestion): Promise<unknown>;
}

const pointOf = (event: PointerEvent): SongDragPoint => ({
	x: event.clientX,
	y: event.clientY,
	shift: event.shiftKey,
	copy: event.ctrlKey || event.altKey
});

/**
 * `hostApi.dragSongs`. The webview gives the pointer to the page where it was pressed until it is let
 * go, so only this page can tell where the songs are. The window around it checks what it can (ADR
 * 0005).
 */
export function dragSongsOut(
	element: HTMLElement,
	songsAt: (pressed: Element) => string[],
	host: Host
): () => void {
	let cancelDrag: (() => void) | undefined;

	function press(event: PointerEvent) {
		const { target } = event;
		if (event.button !== 0 || !event.isPrimary) return;
		if (!(target instanceof Element) || isTextField(target)) return;
		cancelDrag?.();
		host.tell({ kind: 'pressSongs' });
		cancelDrag = followPress(event, () => songsAt(target), host);
	}

	element.addEventListener('pointerdown', press);
	return () => {
		element.removeEventListener('pointerdown', press);
		cancelDrag?.();
	};
}

/** Drags once the pointer is far enough, until it is let go. Returns the function that cancels it. */
function followPress(pressed: PointerEvent, songsAt: () => string[], host: Host): () => void {
	const press = new AbortController();
	const listening = { capture: true, signal: press.signal };
	const { style } = document.documentElement;
	let isDragging = false;

	function end(last?: PageQuestion) {
		if (press.signal.aborted) return;
		press.abort();
		if (!isDragging) return;
		style.removeProperty('cursor');
		if (last) host.tell(last);
	}
	const cancel = () => end({ kind: 'cancelSongs' });

	function start(at: SongDragPoint) {
		const songIds = songsAt();
		if (songIds.length === 0) return end();
		isDragging = true;
		style.setProperty('cursor', 'grabbing');
		host.ask({ kind: 'dragSongs', songIds, at }).catch((err) => {
			console.error('hostApi.dragSongs was refused', err);
			end();
		});
	}

	function move(event: PointerEvent) {
		if (event.pointerId !== pressed.pointerId) return;
		if (isDragging) return host.tell({ kind: 'moveSongs', at: pointOf(event) });
		const { clientX, clientY } = pressed;
		if (Math.hypot(event.clientX - clientX, event.clientY - clientY) >= DRAG_THRESHOLD) {
			start(pointOf(event));
		}
	}

	function letGo(event: PointerEvent) {
		if (event.pointerId !== pressed.pointerId) return;
		if (isDragging) ignoreClick();
		end({ kind: 'dropSongs', at: pointOf(event) });
	}

	function cancelOnEscape(event: KeyboardEvent) {
		if (event.key !== 'Escape' || !isDragging) return;
		event.stopImmediatePropagation();
		cancel();
	}

	// The browser would otherwise drag an image, or select text along the way.
	const refuse = (event: Event) => event.preventDefault();

	window.addEventListener('pointermove', move, listening);
	window.addEventListener('pointerup', letGo, listening);
	window.addEventListener('pointercancel', cancel, listening);
	window.addEventListener('keydown', cancelOnEscape, listening);
	window.addEventListener('dragstart', refuse, listening);
	window.addEventListener('selectstart', refuse, listening);
	return cancel;
}

/** The click that ends a drag is not for what is under the pointer. */
function ignoreClick() {
	const ignoring = new AbortController();
	window.addEventListener('click', (event) => event.stopImmediatePropagation(), {
		capture: true,
		signal: ignoring.signal
	});
	setTimeout(() => ignoring.abort(), 0);
}
