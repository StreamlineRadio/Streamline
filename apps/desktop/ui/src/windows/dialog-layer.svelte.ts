import { moveInside, type Rect, type Size } from './geometry';
import type { WindowModel } from './window-model.svelte';

export interface LayerDialog {
	id: number;
	windowId: string;
	element: HTMLElement;
	/** What the browser made it. Nothing until it is drawn for the first time. */
	size: Size;
	/** Where its top left corner goes. A small workspace can show it further to the left or up. */
	corner?: { x: number; y: number };
}

/** The dialogs of the windows, which are in front of all windows. */
export class DialogLayer {
	/** In the order they opened, so of the dialogs of one window the top one is last. */
	dialogs = $state<LayerDialog[]>([]);
	#model: WindowModel;
	#nextId = 1;

	constructor(model: WindowModel) {
		this.#model = model;
	}

	/** Adds the dialog and blocks `content`, what is in its window. Returns what undoes both. */
	open(windowId: string, element: HTMLElement, content: HTMLElement) {
		const id = this.#nextId++;
		this.dialogs.push({ id, windowId, element, size: { width: 0, height: 0 } });
		this.#block(windowId, content);
		return () => {
			this.dialogs = this.dialogs.filter((dialog) => dialog.id !== id);
			element.remove();
			this.#block(windowId, content);
		};
	}

	has(windowId: string) {
		return this.#topOf(windowId) !== undefined;
	}

	isTop(dialog: LayerDialog) {
		return this.#topOf(dialog.windowId)?.id === dialog.id;
	}

	focusTop(windowId: string) {
		this.#topOf(windowId)?.element.focus();
	}

	resize(dialog: LayerDialog, size: Size) {
		dialog.size = size;
		dialog.corner ??= this.#openingCorner(dialog);
	}

	moveBy(dialog: LayerDialog, dx: number, dy: number) {
		const { x, y } = this.rectOf(dialog);
		dialog.corner = { x: x + dx, y: y + dy };
	}

	rectOf({ corner = { x: 0, y: 0 }, size }: LayerDialog): Rect {
		return moveInside({ ...corner, ...size }, this.#model.viewport);
	}

	/** Dialogs are stacked as their windows are, above all windows and the guide lines. */
	zIndexOf({ windowId }: LayerDialog) {
		return this.#model.windows.length + 1 + (this.#windowOf(windowId)?.zIndex ?? 0);
	}

	/** Centred over the dialog below it, or else over its window. */
	#openingCorner({ id, windowId, size }: LayerDialog) {
		const below = this.#of(windowId)
			.filter((candidate) => candidate.id < id)
			.at(-1);
		const owner = this.#windowOf(windowId);
		const under = below ? this.rectOf(below) : owner && this.#model.rectOf(owner);
		if (!under) return undefined;
		const { x, y } = moveInside(
			{
				x: Math.round(under.x + (under.width - size.width) / 2),
				y: Math.round(under.y + (under.height - size.height) / 2),
				...size
			},
			this.#model.viewport
		);
		return { x, y };
	}

	// On the elements themselves and not in the markup: the focus goes back into them before the
	// page is updated, and what is inert can't take it.
	#block(windowId: string, content: HTMLElement) {
		const dialogs = this.#of(windowId);
		content.toggleAttribute('inert', dialogs.length > 0);
		for (const dialog of dialogs) dialog.element.toggleAttribute('inert', !this.isTop(dialog));
	}

	#of(windowId: string) {
		return this.dialogs.filter((dialog) => dialog.windowId === windowId);
	}

	#topOf(windowId: string) {
		return this.#of(windowId).at(-1);
	}

	#windowOf(windowId: string) {
		return this.#model.windows.find((candidate) => candidate.id === windowId);
	}
}
