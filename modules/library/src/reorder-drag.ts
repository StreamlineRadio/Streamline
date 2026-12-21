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
	/** The pointer was let go at `at`. */
	drop(at: Position): void;
	/** The user pressed Escape. */
	cancel(): void;
}

/**
 * Lets the user drag the song rows inside the element with the pointer. This is a pointer drag
 * in one window, not the webview's own drag and drop, which the app turns off for file drops.
 */
export function dragRows(handlers: RowDragHandlers): Attachment<HTMLElement> {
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
				allowFrom: '[data-song-row]',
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
						if (wasDragging) handlers.drop({ x: event.client.x, y: event.client.y });
					}
				}
			});

		return () => {
			finish();
			interactable.unset();
		};
	};
}
