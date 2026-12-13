import type { Rect, Size } from './geometry';

export const SNAP_DISTANCE = 8;
export const GRID_SIZE = 8;

// Two edges that differ by less than this are the same line, whatever the rounding of the pointer.
const SAME_LINE = 0.5;

export interface Guide {
	orientation: 'vertical' | 'horizontal';
	position: number;
}

export interface ResizeEdges {
	left: boolean;
	right: boolean;
	bottom: boolean;
}

export interface Snapped {
	rect: Rect;
	guides: Guide[];
}

interface AxisSnap {
	shift: number;
	lines: number[];
}

/**
 * How far to shift the `edges` so one of them lies on a target line within the snap distance, or
 * else so `gridEdge` lies on a grid line. A shift outside `allowed` is never taken. Target lines
 * win over the grid, and the lines that end up under an edge are returned for the guides.
 */
function snapAxis(
	edges: number[],
	gridEdge: number,
	targets: number[],
	allowed: { min: number; max: number }
): AxisSnap {
	const fits = (shift: number) => shift >= allowed.min && shift <= allowed.max;
	let nearest: number | undefined;
	for (const edge of edges) {
		for (const target of targets) {
			const shift = target - edge;
			const isCloser = nearest === undefined || Math.abs(shift) < Math.abs(nearest);
			if (Math.abs(shift) <= SNAP_DISTANCE && fits(shift) && isCloser) nearest = shift;
		}
	}
	if (nearest !== undefined) {
		const shift = nearest;
		const lines = targets.filter((target) =>
			edges.some((edge) => Math.abs(target - edge - shift) < SAME_LINE)
		);
		return { shift, lines: [...new Set(lines)] };
	}
	const below = Math.floor(gridEdge / GRID_SIZE) * GRID_SIZE - gridEdge;
	const gridShift = [below, below + GRID_SIZE]
		.filter(fits)
		.sort((first, second) => Math.abs(first) - Math.abs(second))[0];
	return { shift: gridShift ?? 0, lines: [] };
}

function edgeLines(others: Rect[]) {
	return {
		horizontal: others.flatMap(({ x, width }) => [x, x + width]),
		vertical: others.flatMap(({ y, height }) => [y, y + height])
	};
}

function guidesOf(horizontal: AxisSnap, vertical: AxisSnap): Guide[] {
	return [
		...horizontal.lines.map((position) => ({ orientation: 'vertical' as const, position })),
		...vertical.lines.map((position) => ({ orientation: 'horizontal' as const, position }))
	];
}

/** Where a dragged window lands: its edges on the edges of the others and the workspace, else its corner on the grid. */
export function snapMove(rect: Rect, others: Rect[], workspace: Size): Snapped {
	const lines = edgeLines(others);
	const horizontal = snapAxis(
		[rect.x, rect.x + rect.width],
		rect.x,
		[0, workspace.width, ...lines.horizontal],
		{ min: -rect.x, max: workspace.width - rect.width - rect.x }
	);
	const vertical = snapAxis(
		[rect.y, rect.y + rect.height],
		rect.y,
		[0, workspace.height, ...lines.vertical],
		{ min: -rect.y, max: workspace.height - rect.height - rect.y }
	);
	return {
		rect: { ...rect, x: rect.x + horizontal.shift, y: rect.y + vertical.shift },
		guides: guidesOf(horizontal, vertical)
	};
}

/** Where a resized window ends: only the dragged edges move, onto the same lines as in `snapMove`. */
export function snapResize(
	rect: Rect,
	edges: ResizeEdges,
	others: Rect[],
	workspace: Size,
	minimumSize: Size
): Snapped {
	const lines = edgeLines(others);
	const snapped = { ...rect };
	let horizontal: AxisSnap = { shift: 0, lines: [] };
	let vertical: AxisSnap = { shift: 0, lines: [] };
	const targetsX = [0, workspace.width, ...lines.horizontal];
	const right = rect.x + rect.width;
	const bottom = rect.y + rect.height;

	if (edges.left) {
		horizontal = snapAxis([rect.x], rect.x, targetsX, {
			min: -rect.x,
			max: rect.width - minimumSize.width
		});
		snapped.x += horizontal.shift;
		snapped.width -= horizontal.shift;
	}
	if (edges.right) {
		horizontal = snapAxis([right], right, targetsX, {
			min: minimumSize.width - rect.width,
			max: workspace.width - right
		});
		snapped.width += horizontal.shift;
	}
	if (edges.bottom) {
		vertical = snapAxis([bottom], bottom, [0, workspace.height, ...lines.vertical], {
			min: minimumSize.height - rect.height,
			max: workspace.height - bottom
		});
		snapped.height += vertical.shift;
	}
	return { rect: snapped, guides: guidesOf(horizontal, vertical) };
}
