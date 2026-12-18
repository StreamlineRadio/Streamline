import interact from 'interactjs';
import type { Attachment } from 'svelte/attachments';
import type { Position } from './types';

/** How far the pointer goes from where it went down on a row before that is a drag and not a click. */
export const DRAG_THRESHOLD = 4;

export interface RowDragHandlers {
	/**
	 * The pointer went `DRAG_THRESHOLD` pixels from `origin`, where it went down. Returns false
	 * when the row there can't be dragged.
	 */
	begin(origin: Position): boolean;
	move(at: Position): void;
	/**
	 * The pointer was let go at `at`. `add` is set when Ctrl, or Option on a Mac, was held: the songs
	 * are then added where they land instead of moved.
	 */
	drop(at: Position, keys: { add: boolean }): void;
	/** The user pressed Escape. */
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
		};

		function cancelOnEscape(event: KeyboardEvent) {
			if (event.key !== 'Escape' || !dragging) return;
			event.stopPropagation();
			stopInteraction?.();
			finish();
			handlers.cancel();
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
						}
						handlers.move(at);
					},
					end(event) {
						const wasDragging = dragging;
						finish();
						if (!wasDragging) return;
						const add = Boolean(event.ctrlKey || event.altKey);
						handlers.drop({ x: event.client.x, y: event.client.y }, { add });
					}
				}
			});

		return () => {
			finish();
			interactable.unset();
		};
	};
}
