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
					move: (event) => gestures.onMove(event.dx, event.dy, holdsBypassKey(event)),
					end
				}
			})
			.resizable({
				edges: { left: true, right: true, bottom: true, top: false },
				margin: RESIZE_MARGIN,
				ignoreFrom: '[data-modal]',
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
