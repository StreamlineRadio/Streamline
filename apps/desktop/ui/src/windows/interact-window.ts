import interact from 'interactjs';
import type { Attachment } from 'svelte/attachments';
import { MINIMUM_WINDOW_SIZE, type Rect } from './geometry';
import type { ResizeEdges } from './snap';

export interface WindowGestures {
	onMove: (dx: number, dy: number, bypassSnap: boolean) => void;
	onResize: (delta: Rect, edges: ResizeEdges, bypassSnap: boolean) => void;
	onEnd: () => void;
}

const RESIZE_MARGIN = 8;

// Ctrl, and Cmd on macOS, whichever the platform has.
function holdsBypassKey({ ctrlKey, metaKey }: { ctrlKey: boolean; metaKey: boolean }) {
	return ctrlKey || metaKey;
}

export function interactWindow(gestures: WindowGestures): Attachment<HTMLElement> {
	return (element) => {
		const interactable = interact(element)
			.draggable({
				allowFrom: '[data-drag-handle]',
				modifiers: [interact.modifiers.restrictRect({ restriction: 'parent' })],
				listeners: {
					move: (event) => gestures.onMove(event.dx, event.dy, holdsBypassKey(event)),
					end: () => gestures.onEnd()
				}
			})
			.resizable({
				edges: { left: true, right: true, bottom: true, top: false },
				margin: RESIZE_MARGIN,
				ignoreFrom: '[data-modal]',
				modifiers: [
					interact.modifiers.restrictEdges({ outer: 'parent' }),
					interact.modifiers.restrictSize({ min: MINIMUM_WINDOW_SIZE })
				],
				listeners: {
					move: (event) =>
						gestures.onResize(
							{
								x: event.deltaRect.left,
								y: event.deltaRect.top,
								width: event.deltaRect.width,
								height: event.deltaRect.height
							},
							{
								left: Boolean(event.edges?.left),
								right: Boolean(event.edges?.right),
								bottom: Boolean(event.edges?.bottom)
							},
							holdsBypassKey(event)
						),
					end: () => gestures.onEnd()
				}
			});
		return () => interactable.unset();
	};
}
