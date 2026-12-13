import interact from 'interactjs';
import type { Attachment } from 'svelte/attachments';
import type { Rect } from './geometry';

export interface WindowGestures {
	onMove: (dx: number, dy: number) => void;
	onResize: (delta: Rect) => void;
	onEnd: () => void;
}

const MIN_SIZE = { width: 200, height: 150 };
const RESIZE_MARGIN = 8;

export function interactWindow(gestures: WindowGestures): Attachment<HTMLElement> {
	return (element) => {
		const interactable = interact(element)
			.draggable({
				allowFrom: '[data-drag-handle]',
				modifiers: [interact.modifiers.restrictRect({ restriction: 'parent' })],
				listeners: {
					move: (event) => gestures.onMove(event.dx, event.dy),
					end: () => gestures.onEnd()
				}
			})
			.resizable({
				edges: { left: true, right: true, bottom: true, top: false },
				margin: RESIZE_MARGIN,
				ignoreFrom: '[data-modal]',
				modifiers: [
					interact.modifiers.restrictEdges({ outer: 'parent' }),
					interact.modifiers.restrictSize({ min: MIN_SIZE })
				],
				listeners: {
					move: ({ deltaRect }) =>
						gestures.onResize({
							x: deltaRect.left,
							y: deltaRect.top,
							width: deltaRect.width,
							height: deltaRect.height
						}),
					end: () => gestures.onEnd()
				}
			});
		return () => interactable.unset();
	};
}
