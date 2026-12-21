/** How tall a row of the list is, in CSS pixels. The list needs it to know which rows are in view. */
export const ROW_HEIGHT = 44;

/** How close to the top or bottom of the list a drag has to be for the list to scroll. */
export const EDGE_SIZE = 28;

/** Pixels per tick that the list scrolls at its very edge. */
export const MAX_EDGE_SPEED = 18;

/**
 * The line the cursor is at: 0 is above the first row and `total` below the last. The half of the
 * row under the cursor decides whether it is above or below it. `listTop` is the top of the list
 * on the screen, and `scrollTop` how far the rows are scrolled.
 */
export function lineAt(y: number, listTop: number, scrollTop: number, total: number): number {
	const line = Math.round((y - listTop + scrollTop) / ROW_HEIGHT);
	return Math.min(Math.max(line, 0), total);
}

/** Pixels per tick to scroll the list while files are dragged at `y`: up is negative. */
export function edgeSpeed(y: number, listTop: number, listBottom: number): number {
	if (listBottom - listTop < EDGE_SIZE * 2) return 0;
	const fromTop = y - listTop;
	const fromBottom = listBottom - y;
	if (fromTop < EDGE_SIZE) return -speedAt(fromTop);
	if (fromBottom < EDGE_SIZE) return speedAt(fromBottom);
	return 0;
}

const speedAt = (distanceFromEdge: number) =>
	Math.ceil((1 - Math.max(distanceFromEdge, 0) / EDGE_SIZE) * MAX_EDGE_SPEED);

/**
 * Whether dropping the rows at `indexes`, from the top down, on `line` leaves the list as it is:
 * they sit together, and the line is in them or right beside them. Rows apart come together.
 */
export function isNoMove(indexes: number[], line: number): boolean {
	const first = indexes[0];
	const last = indexes.at(-1);
	if (first === undefined || last === undefined || last - first !== indexes.length - 1) {
		return false;
	}
	return line >= first && line <= last + 1;
}
