import { describe, expect, it } from 'vitest';
import {
	COMPACT_ROW_HEIGHT,
	EDGE_SIZE,
	MAX_EDGE_SPEED,
	ROW_HEIGHT,
	edgeSpeed,
	isNoMove,
	keepTopRow,
	lineAt,
	rowHeightOf
} from './drop-spot';

describe('rowHeightOf', () => {
	it('is 44 px in the normal view and 24 px in the compact view', () => {
		expect(rowHeightOf(false)).toBe(ROW_HEIGHT);
		expect(rowHeightOf(true)).toBe(COMPACT_ROW_HEIGHT);
		expect([ROW_HEIGHT, COMPACT_ROW_HEIGHT]).toEqual([44, 24]);
	});
});

describe('keepTopRow', () => {
	it('puts the row that is at the top of the list at the top again, at the other height', () => {
		expect(keepTopRow(10 * ROW_HEIGHT, ROW_HEIGHT, COMPACT_ROW_HEIGHT)).toBe(
			10 * COMPACT_ROW_HEIGHT
		);
		expect(keepTopRow(10 * COMPACT_ROW_HEIGHT, COMPACT_ROW_HEIGHT, ROW_HEIGHT)).toBe(
			10 * ROW_HEIGHT
		);
	});

	it('keeps a row that is part way up out of view by the same part of its height', () => {
		expect(keepTopRow(10 * ROW_HEIGHT + 22, ROW_HEIGHT, COMPACT_ROW_HEIGHT)).toBe(
			10 * COMPACT_ROW_HEIGHT + 12
		);
	});

	it('never moves to the row below the top one, whatever the rounding', () => {
		for (let scrollTop = 0; scrollTop < 20 * ROW_HEIGHT; scrollTop++) {
			const row = Math.floor(scrollTop / ROW_HEIGHT);
			const moved = keepTopRow(scrollTop, ROW_HEIGHT, COMPACT_ROW_HEIGHT);
			expect(Math.floor(moved / COMPACT_ROW_HEIGHT)).toBe(row);
		}
	});

	it('stays at the top of an unscrolled list', () => {
		expect(keepTopRow(0, ROW_HEIGHT, COMPACT_ROW_HEIGHT)).toBe(0);
	});
});

describe.each([
	['normal', ROW_HEIGHT],
	['compact', COMPACT_ROW_HEIGHT]
])('lineAt in the %s view', (_view, rowHeight) => {
	const listTop = 100;

	it('is the line above the row when the cursor is in its upper half, and the one below in its lower half', () => {
		expect(lineAt(listTop + rowHeight * 2 + 1, listTop, 0, 10, rowHeight)).toBe(2);
		expect(lineAt(listTop + rowHeight * 2.5 - 1, listTop, 0, 10, rowHeight)).toBe(2);
		expect(lineAt(listTop + rowHeight * 2.5 + 1, listTop, 0, 10, rowHeight)).toBe(3);
		expect(lineAt(listTop + rowHeight * 3 - 1, listTop, 0, 10, rowHeight)).toBe(3);
	});

	it('counts the rows that are scrolled away', () => {
		expect(lineAt(listTop + 5, listTop, rowHeight * 40, 100, rowHeight)).toBe(40);
	});

	it('is the bottom below the last row, and the top above the first', () => {
		expect(lineAt(listTop + rowHeight * 50, listTop, 0, 10, rowHeight)).toBe(10);
		expect(lineAt(listTop - 20, listTop, 0, 10, rowHeight)).toBe(0);
	});

	it('is at the top and the bottom of an empty list', () => {
		expect(lineAt(listTop + 70, listTop, 0, 0, rowHeight)).toBe(0);
	});
});

describe('edgeSpeed', () => {
	const top = 100;
	const bottom = 400;

	it('is zero away from the edges', () => {
		expect(edgeSpeed(top + EDGE_SIZE + 1, top, bottom)).toBe(0);
		expect(edgeSpeed(bottom - EDGE_SIZE - 1, top, bottom)).toBe(0);
	});

	it('scrolls up near the top and down near the bottom, faster the closer the cursor is to the edge', () => {
		expect(edgeSpeed(top + EDGE_SIZE - 1, top, bottom)).toBeLessThan(0);
		expect(edgeSpeed(bottom - EDGE_SIZE + 1, top, bottom)).toBeGreaterThan(0);
		expect(Math.abs(edgeSpeed(top + 2, top, bottom))).toBeGreaterThan(
			Math.abs(edgeSpeed(top + EDGE_SIZE - 5, top, bottom))
		);
		expect(edgeSpeed(top, top, bottom)).toBe(-MAX_EDGE_SPEED);
		expect(edgeSpeed(bottom, top, bottom)).toBe(MAX_EDGE_SPEED);
	});

	it('does not scroll a list that is too short to have two edges', () => {
		expect(edgeSpeed(105, 100, 110)).toBe(0);
	});
});

describe('isNoMove', () => {
	it('is when one row is dropped on the line above it or below it', () => {
		expect(isNoMove([4], 4)).toBe(true);
		expect(isNoMove([4], 5)).toBe(true);
		expect(isNoMove([4], 3)).toBe(false);
		expect(isNoMove([4], 6)).toBe(false);
	});

	it('is when rows that sit together are dropped on a line in or beside them', () => {
		expect(isNoMove([4, 5, 6], 4)).toBe(true);
		expect(isNoMove([4, 5, 6], 6)).toBe(true);
		expect(isNoMove([4, 5, 6], 7)).toBe(true);
		expect(isNoMove([4, 5, 6], 3)).toBe(false);
		expect(isNoMove([4, 5, 6], 8)).toBe(false);
	});

	it('is not when the rows do not sit together, because they would come together', () => {
		expect(isNoMove([4, 6], 5)).toBe(false);
		expect(isNoMove([1, 9], 1)).toBe(false);
	});

	it('is not when there is no row to move, or the rows are not known', () => {
		expect(isNoMove([], 0)).toBe(false);
	});
});
