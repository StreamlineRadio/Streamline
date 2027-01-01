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

/** What was held when the pointer went down. `additive` is Ctrl, or Cmd on a Mac, as for a click on a row. */
export interface PressKeys {
	shift: boolean;
	additive: boolean;
}

export interface RowDragHandlers {
	/**
	 * The pointer went `DRAG_THRESHOLD` pixels from `origin`, where it went down with the keys of
	 * `press`. Returns false when the row there can't be dragged.
	 */
	begin(origin: Position, press: PressKeys): boolean;
	move(at: Position, keys: DragKeys): void;
	/** The pointer was let go at `at`. */
	drop(at: Position, keys: DragKeys): void;
	/** The user pressed Escape, the pointer got lost or the rows went away. */
	cancel(): void;
	/** Comes after `cancel` when it was Escape, with which the button is still down. */
	escaped?(): void;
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
		/** interact.js only tells what is held while the pointer moves. */
		let press: PressKeys = { shift: false, additive: false };
		let dragging = false;
		let stopInteraction: (() => void) | undefined;

		const finish = () => {
			origin = undefined;
			dragging = false;
			stopInteraction = undefined;
			window.removeEventListener('keydown', cancelOnEscape, true);
			window.removeEventListener('pointercancel', cancel, true);
		};

		function cancel() {
			stopInteraction?.();
			finish();
			handlers.cancel();
		}

		function notePress({ shiftKey, ctrlKey, metaKey }: PointerEvent) {
			press = { shift: shiftKey, additive: ctrlKey || metaKey };
		}
		element.addEventListener('pointerdown', notePress, true);

		function cancelOnEscape(event: KeyboardEvent) {
			if (event.key !== 'Escape' || !dragging) return;
			event.stopPropagation();
			cancel();
			handlers.escaped?.();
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
							if (!handlers.begin(origin, press)) {
								event.interaction.stop();
								finish();
								return;
							}
							dragging = true;
							window.addEventListener('keydown', cancelOnEscape, true);
							// interact.js ends a drag that lost its pointer like one that was let go.
							window.addEventListener('pointercancel', cancel, true);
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
			element.removeEventListener('pointerdown', notePress, true);
			interactable.unset();
		};
	};
}
