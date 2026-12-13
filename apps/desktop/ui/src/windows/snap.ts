import type { Rect, Size } from './geometry';

const SNAP_DISTANCE = 8;
const GRID_SIZE = 8;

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
 * else so `gridEdge` lies on a grid line. Target lines win over the grid, and the lines that end
 * up under an edge are returned for the guides. A shift that `fits` refuses is never taken.
 *
 * The workspace edges are targets, so a window inside the workspace stays inside: a shift that
 * would take it out is always farther away than the one to the workspace edge.
 */
function snapAxis(
	edges: number[],
	gridEdge: number,
	targets: number[],
	fits: (shift: number) => boolean = () => true
): AxisSnap {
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

export function snapMove(rect: Rect, others: Rect[], workspace: Size): Snapped {
	const lines = edgeLines(others);
	const horizontal = snapAxis([rect.x, rect.x + rect.width], rect.x, [
		0,
		workspace.width,
		...lines.horizontal
	]);
	const vertical = snapAxis([rect.y, rect.y + rect.height], rect.y, [
		0,
		workspace.height,
		...lines.vertical
	]);
	return {
		rect: { ...rect, x: rect.x + horizontal.shift, y: rect.y + vertical.shift },
		guides: guidesOf(horizontal, vertical)
	};
}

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
		horizontal = snapAxis(
			[rect.x],
			rect.x,
			targetsX,
			(shift) => shift <= rect.width - minimumSize.width
		);
		snapped.x += horizontal.shift;
		snapped.width -= horizontal.shift;
	}
	if (edges.right) {
		horizontal = snapAxis(
			[right],
			right,
			targetsX,
			(shift) => shift >= minimumSize.width - rect.width && shift <= workspace.width - right
		);
		snapped.width += horizontal.shift;
	}
	if (edges.bottom) {
		vertical = snapAxis(
			[bottom],
			bottom,
			[0, workspace.height, ...lines.vertical],
			(shift) => shift >= minimumSize.height - rect.height && shift <= workspace.height - bottom
		);
		snapped.height += vertical.shift;
	}
	return { rect: snapped, guides: guidesOf(horizontal, vertical) };
}
