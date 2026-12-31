export interface Size {
	width: number;
	height: number;
}

export interface Rect extends Size {
	x: number;
	y: number;
}

export const MINIMUM_WINDOW_SIZE: Size = { width: 200, height: 150 };

/** How far from its left, right and bottom edge a window starts a resize, in pixels. */
export const RESIZE_MARGIN = 8;

/** The same where a scrollbar is at its right edge, so that enough of the scrollbar is left to grab. */
export const RESIZE_MARGIN_ON_SCROLLBAR = 4;

export const WINDOW_BORDER = 1;

/** From the top of a window, its border included, to the bottom of the title bar that takes hold of it. */
export const TITLE_BAR_HEIGHT = 33;

/** What is left of a minimized window: the title bar, and the border below it. */
export const MINIMIZED_HEIGHT = TITLE_BAR_HEIGHT + 1;

/** How much of a title bar has to show, across and down, to take hold of it. */
const GRAB_SIZE = 16;

export function isReachable(rect: Rect, viewport: Size): boolean {
	const visibleWidth = Math.min(rect.x + rect.width, viewport.width) - Math.max(rect.x, 0);
	const visibleHeight = Math.min(rect.y + TITLE_BAR_HEIGHT, viewport.height) - Math.max(rect.y, 0);
	return visibleWidth >= GRAB_SIZE && visibleHeight >= GRAB_SIZE;
}

/** Moves the window to the nearest place inside the viewport, and leaves its size alone. */
export function moveInside(rect: Rect, viewport: Size): Rect {
	return {
		...rect,
		x: Math.max(0, Math.min(rect.x, viewport.width - rect.width)),
		y: Math.max(0, Math.min(rect.y, viewport.height - rect.height))
	};
}
