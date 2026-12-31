import interact from 'interactjs';
import type { Attachment } from 'svelte/attachments';
import { MINIMUM_WINDOW_SIZE, RESIZE_MARGIN, type Rect } from './geometry';
import type { ResizeEdges } from './snap';

export interface WindowGestures {
	/** A minimized window only moves. */
	resizable: boolean;
	onMove: (dx: number, dy: number, bypassSnap: boolean) => void;
	onResize: (delta: Rect, edges: ResizeEdges, bypassSnap: boolean) => void;
	onEnd: () => void;
}

function holdsBypassKey({ ctrlKey, metaKey }: { ctrlKey: boolean; metaKey: boolean }) {
	return ctrlKey || metaKey;
}

export function interactWindow(gestures: WindowGestures): Attachment<HTMLElement> {
	return (element) => {
		// The workspace, and the place the window had when the gesture began. A window that sticks out
		// of the workspace may stay where it is: restricting it to the workspace would make it jump.
		let startPlace: DOMRect | undefined;
		const reach = () => {
			startPlace ??= element.getBoundingClientRect();
			const workspace = element.parentElement!.getBoundingClientRect();
			return {
				left: Math.min(workspace.left, startPlace.left),
				top: Math.min(workspace.top, startPlace.top),
				right: Math.max(workspace.right, startPlace.right),
				bottom: Math.max(workspace.bottom, startPlace.bottom)
			};
		};
		const end = () => {
			startPlace = undefined;
			gestures.onEnd();
		};
		const interactable = interact(element)
			.draggable({
				allowFrom: '[data-drag-handle]',
				modifiers: [interact.modifiers.restrictRect({ restriction: reach })],
				listeners: {
					// For what has a cursor of its own, which shows that of the drag meanwhile.
					start: () => element.setAttribute('data-dragging', ''),
					move: (event) => gestures.onMove(event.dx, event.dy, holdsBypassKey(event)),
					end: () => {
						element.removeAttribute('data-dragging');
						end();
					}
				}
			})
			.resizable({
				enabled: gestures.resizable,
				edges: { left: true, right: true, bottom: true, top: false },
				margin: RESIZE_MARGIN,
				// To interact.js any place past an edge is on that edge, also in a menu next to the window.
				ignoreFrom: '[data-dimmed], [role="menu"]',
				modifiers: [
					interact.modifiers.restrictEdges({ outer: reach }),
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
					end
				}
			});
		return () => interactable.unset();
	};
}

/** Lets the dialog in the slot be dragged by its header, inside what the slot is in. */
export function interactDialog(onMove: (dx: number, dy: number) => void): Attachment<HTMLElement> {
	return (slot) => {
		const interactable = interact(slot).draggable({
			allowFrom: '[data-drag-handle]',
			ignoreFrom: 'button',
			modifiers: [interact.modifiers.restrictRect({ restriction: 'parent' })],
			listeners: { move: (event) => onMove(event.dx, event.dy) }
		});
		return () => interactable.unset();
	};
}
