import { TITLE_BAR_HEIGHT, type Rect, type Size } from './geometry';

/** The space around a window in the layout of the first run. */
const SPACE = 16;

/**
 * Where a new window goes: the first spot in the workspace, row by row from the top and from the
 * left in each row, where it covers no other window. One with some space around it goes first, then
 * one right against the others. In a workspace without such a spot it goes to the middle, or a title
 * bar or more down and right of it, so it doesn't lie on the new window that is there.
 */
export function freeSpot(size: Size, taken: Rect[], viewport: Size): { x: number; y: number } {
	return (
		firstSpot(size, taken, viewport, SPACE) ??
		firstSpot(size, taken, viewport, 0) ??
		middleSpot(size, taken, viewport)
	);
}

/**
 * The middle, and from there one title bar further down and right at a time, as long as the window
 * stays inside the workspace. The first of those where the fewest title bars are in the way, so that
 * after the last one it starts from the middle again.
 */
function middleSpot(size: Size, taken: Rect[], viewport: Size) {
	const x = Math.max(0, Math.round((viewport.width - size.width) / 2));
	const y = Math.max(0, Math.round((viewport.height - size.height) / 2));
	const room = Math.min(viewport.width - size.width - x, viewport.height - size.height - y);
	const spots = Array.from(
		{ length: Math.floor(Math.max(0, room) / TITLE_BAR_HEIGHT) + 1 },
		(_, step) => ({ x: x + step * TITLE_BAR_HEIGHT, y: y + step * TITLE_BAR_HEIGHT })
	);
	// Wider than high: the middle of a window depends on its size, so the one before it can be to the
	// side of these steps, and what has to stay readable is the start of its title.
	const inTheWay = (spot: { x: number; y: number }) =>
		taken.filter(
			(rect) =>
				Math.abs(rect.y - spot.y) < TITLE_BAR_HEIGHT &&
				Math.abs(rect.x - spot.x) < 2 * TITLE_BAR_HEIGHT
		).length;
	return spots.reduce((best, spot) => (inTheWay(spot) < inTheWay(best) ? spot : best));
}

/**
 * A window in a free spot can move left and up until something stops it. So when there is a spot at
 * all, there is one that starts at the edge of the workspace or where another window ends.
 */
function firstSpot(size: Size, taken: Rect[], viewport: Size, space: number) {
	const starts = (ends: number[]) =>
		[0, ...ends.map(Math.ceil)]
			.filter((end) => end >= 0)
			.map((end) => end + space)
			.sort((first, second) => first - second);
	const columns = starts(taken.map(({ x, width }) => x + width));
	for (const y of starts(taken.map(({ y, height }) => y + height))) {
		if (y + size.height + space > viewport.height) return undefined;
		const x = columns.find(
			(x) =>
				x + size.width + space <= viewport.width &&
				taken.every((rect) => !overlap({ x, y, ...size }, rect, space))
		);
		if (x !== undefined) return { x, y };
	}
	return undefined;
}

function overlap(first: Rect, second: Rect, space: number) {
	return (
		first.x < second.x + second.width + space &&
		second.x < first.x + first.width + space &&
		first.y < second.y + second.height + space &&
		second.y < first.y + first.height + space
	);
}
