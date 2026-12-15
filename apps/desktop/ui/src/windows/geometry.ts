export interface Size {
	width: number;
	height: number;
}

export interface Rect extends Size {
	x: number;
	y: number;
}

export const MINIMUM_WINDOW_SIZE: Size = { width: 200, height: 150 };

export function fitInside(rect: Rect, viewport: Size): Rect {
	const width = Math.min(rect.width, viewport.width);
	const height = Math.min(rect.height, viewport.height);
	return {
		x: Math.min(Math.max(rect.x, 0), viewport.width - width),
		y: Math.min(Math.max(rect.y, 0), viewport.height - height),
		width,
		height
	};
}
