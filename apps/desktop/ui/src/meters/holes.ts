import type { Rect, Size } from '../windows/geometry';

/** The part that both have, which can be empty. */
export function intersection(first: Rect, second: Rect): Rect {
	const x = Math.max(first.x, second.x);
	const y = Math.max(first.y, second.y);
	return {
		x,
		y,
		width: Math.max(0, Math.min(first.x + first.width, second.x + second.width) - x),
		height: Math.max(0, Math.min(first.y + first.height, second.y + second.height) - y)
	};
}

export const areaOf = ({ width, height }: Rect) => width * height;

export const overlaps = (first: Rect, second: Rect) => areaOf(intersection(first, second)) > 0;

export const movedBy = (rect: Rect, dx: number, dy: number): Rect => ({
	...rect,
	x: rect.x + dx,
	y: rect.y + dy
});

/** To whole pixels, so that nothing of it falls outside. */
export function outwards({ x, y, width, height }: Rect): Rect {
	const [left, top] = [Math.floor(x), Math.floor(y)];
	return {
		x: left,
		y: top,
		width: Math.ceil(x + width) - left,
		height: Math.ceil(y + height) - top
	};
}

/** The box around all of them, with its edges on a grid. */
export function boxAround(rects: readonly Rect[], grid: number): Rect {
	if (rects.length === 0) return { x: 0, y: 0, width: 0, height: 0 };
	const left = Math.floor(Math.min(...rects.map(({ x }) => x)) / grid) * grid;
	const top = Math.floor(Math.min(...rects.map(({ y }) => y)) / grid) * grid;
	const right = Math.ceil(Math.max(...rects.map(({ x, width }) => x + width)) / grid) * grid;
	const bottom = Math.ceil(Math.max(...rects.map(({ y, height }) => y + height)) / grid) * grid;
	return { x: left, y: top, width: right - left, height: bottom - top };
}

/** How far the shadow of a window goes past its edges, at most. */
const SHADOW = 64;

/** The `clip-path` of a box with holes in it, which count from its corner. The shadow stays. */
export function clipAround(holes: readonly Rect[], { width, height }: Size): string | undefined {
	if (holes.length === 0) return undefined;
	const outline = pathOf({
		x: -SHADOW,
		y: -SHADOW,
		width: width + 2 * SHADOW,
		height: height + 2 * SHADOW
	});
	return `path(evenodd, "${outline}${holes.map(pathOf).join('')}")`;
}

const pathOf = ({ x, y, width, height }: Rect) => `M${x} ${y}h${width}v${height}h${-width}Z`;
