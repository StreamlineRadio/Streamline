import interact from 'interactjs';
import type { Attachment } from 'svelte/attachments';
import type { Position } from './types';

/** How far the pointer goes from where it went down on a row before that is a drag and not a click. */
export const DRAG_THRESHOLD = 4;

/** What is held during a drag. `add` is Ctrl, or Option on a Mac: the songs are added where they land instead of moved. */
export interface DragKeys {
	shift: boolean;
	add: boolean;
}

const keysOf = (event: { shiftKey: boolean; ctrlKey: boolean; altKey: boolean }): DragKeys => ({
	shift: event.shiftKey,
	add: event.ctrlKey || event.altKey
});

export interface RowDragHandlers {
	/**
	 * The pointer went `DRAG_THRESHOLD` pixels from `origin`, where it went down. Returns false
	 * when the row there can't be dragged.
	 */
	begin(origin: Position): boolean;
	move(at: Position, keys: DragKeys): void;
	/** The pointer was let go at `at`. */
	drop(at: Position, keys: DragKeys): void;
	/** The user pressed Escape or went to another app, the pointer got lost or the rows went away. */
	cancel(): void;
}

/**
 * Lets the user drag the rows inside the element that match `allowFrom` with the pointer. This is
 * a pointer drag in the page, not the webview's own drag and drop, which the app turns off for
 * file drops.
 */
export function dragRows(
	handlers: RowDragHandlers,
	allowFrom = '[data-song-row]'
): Attachment<HTMLElement> {
	return (element) => {
		let origin: Position | undefined;
		let dragging = false;
		let stopInteraction: (() => void) | undefined;

		const finish = () => {
			origin = undefined;
			dragging = false;
			stopInteraction = undefined;
			window.removeEventListener('keydown', cancelOnEscape, true);
			window.removeEventListener('pointercancel', cancel, true);
			window.removeEventListener('blur', cancelWhenAway);
		};

		function cancel() {
			stopInteraction?.();
			finish();
			handlers.cancel();
		}

		function cancelOnEscape(event: KeyboardEvent) {
			if (event.key !== 'Escape' || !dragging) return;
			event.stopPropagation();
			cancel();
		}

		/** Another app has the focus, so the user can't cancel any more. The page of a plugin is no other app. */
		function cancelWhenAway() {
			if (!document.hasFocus()) cancel();
		}

		const interactable = interact(element)
			.styleCursor(false)
			.draggable({
				allowFrom,
				listeners: {
					start(event) {
						origin = { x: event.clientX0, y: event.clientY0 };
						dragging = false;
						stopInteraction = () => event.interaction.stop();
					},
					move(event) {
						if (!origin) return;
						const at = { x: event.client.x, y: event.client.y };
						if (!dragging) {
							if (Math.hypot(at.x - origin.x, at.y - origin.y) < DRAG_THRESHOLD) return;
							if (!handlers.begin(origin)) {
								event.interaction.stop();
								finish();
								return;
							}
							dragging = true;
							window.addEventListener('keydown', cancelOnEscape, true);
							// interact.js ends a drag that lost its pointer like one that was let go.
							window.addEventListener('pointercancel', cancel, true);
							window.addEventListener('blur', cancelWhenAway);
						}
						handlers.move(at, keysOf(event));
					},
					end(event) {
						const wasDragging = dragging;
						finish();
						if (!wasDragging) return;
						handlers.drop({ x: event.client.x, y: event.client.y }, keysOf(event));
					}
				}
			});

		return () => {
			if (dragging) cancel();
			finish();
			interactable.unset();
		};
	};
}
