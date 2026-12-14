import { describe, expect, it } from 'vitest';
import type { Rect } from './geometry';
import { snapMove, snapResize, type ResizeEdges } from './snap';

const workspace = { width: 1000, height: 600 };
const minimumSize = { width: 200, height: 150 };

function rect(x: number, y: number, width = 300, height = 200): Rect {
	return { x, y, width, height };
}

function resize(moving: Rect, draggedEdges: Partial<ResizeEdges>, others: Rect[] = []) {
	const edges = { left: false, right: false, bottom: false, ...draggedEdges };
	return snapResize(moving, edges, others, workspace, minimumSize);
}

describe('snapMove', () => {
	describe('to the edges of other windows', () => {
		const other = rect(400, 100, 200, 150);

		it('snaps the left edge to the right edge of another window', () => {
			const { rect: snapped, guides } = snapMove(rect(605, 300), [other], workspace);

			expect(snapped.x).toBe(600);
			expect(guides).toContainEqual({ orientation: 'vertical', position: 600 });
		});

		it('snaps the right edge to the left edge of another window', () => {
			const { rect: snapped, guides } = snapMove(rect(97, 300), [other], workspace);

			expect(snapped.x).toBe(100);
			expect(guides).toContainEqual({ orientation: 'vertical', position: 400 });
		});

		it('snaps the left edge to the left edge of another window', () => {
			const { rect: snapped } = snapMove(rect(395, 300), [other], workspace);

			expect(snapped.x).toBe(400);
		});

		it('snaps the right edge to the right edge of another window', () => {
			const { rect: snapped } = snapMove(rect(306, 300), [other], workspace);

			expect(snapped.x).toBe(300);
		});

		it('snaps the top edge to the bottom edge of another window', () => {
			const { rect: snapped, guides } = snapMove(rect(700, 253), [other], workspace);

			expect(snapped.y).toBe(250);
			expect(guides).toContainEqual({ orientation: 'horizontal', position: 250 });
		});

		it('snaps the bottom edge to the top edge of another window', () => {
			const { rect: snapped, guides } = snapMove(rect(700, 55, 300, 50), [other], workspace);

			expect(snapped.y).toBe(50);
			expect(guides).toContainEqual({ orientation: 'horizontal', position: 100 });
		});

		it('snaps from 8 px away but not from 9 px away', () => {
			const near = snapMove(rect(608, 300), [other], workspace);
			const far = snapMove(rect(609, 300), [other], workspace);

			expect(near.rect.x).toBe(600);
			expect(far.rect.x).toBe(608);
			expect(far.guides).toEqual([]);
		});

		it('snaps to the nearest of two edges', () => {
			const neighbours = [rect(400, 0, 200, 100), rect(405, 0, 200, 100)];

			const { rect: snapped } = snapMove(rect(403, 300), neighbours, workspace);

			expect(snapped.x).toBe(405);
		});

		it('snaps to the edge of a window it does not touch', () => {
			const { rect: snapped } = snapMove(rect(605, 400), [other], workspace);

			expect(snapped.x).toBe(600);
		});

		it('shows a guide for each edge that lines up', () => {
			const left = rect(100, 0, 200, 100);
			const right = rect(500, 0, 200, 100);

			const { rect: snapped, guides } = snapMove(
				rect(302, 300, 200, 100),
				[left, right],
				workspace
			);

			expect(snapped.x).toBe(300);
			expect(guides).toHaveLength(2);
			expect(guides).toContainEqual({ orientation: 'vertical', position: 300 });
			expect(guides).toContainEqual({ orientation: 'vertical', position: 500 });
		});

		it('shows no guide for a line near the edge that the window did not snap to', () => {
			const near = [rect(100, 0, 200, 100), rect(98, 200, 200, 100)];

			const { rect: snapped, guides } = snapMove(rect(302, 450, 200, 100), near, workspace);

			expect(snapped.x).toBe(300);
			expect(guides).toEqual([{ orientation: 'vertical', position: 300 }]);
		});

		it('treats lines less than half a pixel apart as one line', () => {
			const apart = [rect(100, 0, 200, 100), rect(100.3, 200, 200, 100)];

			const { guides } = snapMove(rect(302, 450, 200, 100), apart, workspace);

			expect(guides).toHaveLength(2);
		});

		it('shows one guide when several windows share the edge', () => {
			const column = [rect(400, 0, 200, 100), rect(400, 300, 200, 100)];

			const { guides } = snapMove(rect(602, 450, 300, 100), column, workspace);

			expect(guides.filter(({ orientation }) => orientation === 'vertical')).toEqual([
				{ orientation: 'vertical', position: 600 }
			]);
		});

		it('keeps the size', () => {
			const { rect: snapped } = snapMove(rect(605, 300), [other], workspace);

			expect(snapped).toMatchObject({ width: 300, height: 200 });
		});
	});

	describe('to the edges of the workspace', () => {
		it('snaps the left and top edge', () => {
			const { rect: snapped, guides } = snapMove(rect(5, 6), [], workspace);

			expect(snapped).toMatchObject({ x: 0, y: 0 });
			expect(guides).toContainEqual({ orientation: 'vertical', position: 0 });
			expect(guides).toContainEqual({ orientation: 'horizontal', position: 0 });
		});

		it('snaps the right edge', () => {
			const { rect: snapped, guides } = snapMove(rect(693, 100), [], workspace);

			expect(snapped.x).toBe(700);
			expect(guides).toContainEqual({ orientation: 'vertical', position: 1000 });
		});

		it('snaps the bottom edge', () => {
			const { rect: snapped, guides } = snapMove(rect(100, 395), [], workspace);

			expect(snapped.y).toBe(400);
			expect(guides).toContainEqual({ orientation: 'horizontal', position: 600 });
		});

		it('keeps a window at the right and bottom edge where it is when the grid does not line up', () => {
			const { rect: snapped } = snapMove(rect(703, 403), [], { width: 1003, height: 603 });

			expect(snapped).toMatchObject({ x: 703, y: 403 });
		});
	});

	describe('to the grid', () => {
		it('puts the top left corner on the nearest 8 px grid line', () => {
			const { rect: snapped } = snapMove(rect(101, 53), [], workspace);

			expect(snapped).toMatchObject({ x: 104, y: 56 });
		});

		it('rounds down when the lower grid line is nearer', () => {
			const { rect: snapped } = snapMove(rect(98, 59), [], workspace);

			expect(snapped).toMatchObject({ x: 96, y: 56 });
		});

		it('leaves a window that is on the grid where it is', () => {
			const { rect: snapped } = snapMove(rect(104, 56), [], workspace);

			expect(snapped).toMatchObject({ x: 104, y: 56 });
		});

		it('shows no guide for a grid line', () => {
			const { guides } = snapMove(rect(101, 53), [], workspace);

			expect(guides).toEqual([]);
		});

		it('prefers an edge over a grid line', () => {
			const { rect: snapped } = snapMove(rect(198, 100), [rect(3, 400, 200, 100)], workspace);

			expect(snapped.x).toBe(203);
		});

		it('snaps each direction on its own', () => {
			const { rect: snapped } = snapMove(rect(198, 101), [rect(3, 400, 200, 100)], workspace);

			expect(snapped).toMatchObject({ x: 203, y: 104 });
		});
	});
});

describe('snapResize', () => {
	describe('the right edge', () => {
		it('snaps to the left edge of another window', () => {
			const { rect: snapped, guides } = resize(rect(100, 300), { right: true }, [
				rect(405, 0, 200, 100)
			]);

			expect(snapped).toMatchObject({ x: 100, width: 305 });
			expect(guides).toContainEqual({ orientation: 'vertical', position: 405 });
		});

		it('snaps to the right edge of the workspace', () => {
			const { rect: snapped, guides } = resize(rect(600, 100, 395, 200), { right: true });

			expect(snapped).toMatchObject({ x: 600, width: 400 });
			expect(guides).toContainEqual({ orientation: 'vertical', position: 1000 });
		});

		it('snaps to the grid when no edge is near', () => {
			const { rect: snapped, guides } = resize(rect(100, 300, 303, 200), { right: true });

			expect(snapped).toMatchObject({ x: 100, width: 300 });
			expect(guides).toEqual([]);
		});

		it('leaves the other edges alone', () => {
			const { rect: snapped } = resize(rect(101, 53, 302, 203), { right: true });

			expect(snapped).toMatchObject({ x: 101, y: 53, height: 203 });
		});
	});

	describe('the left edge', () => {
		it('snaps to the right edge of another window and keeps the right edge where it is', () => {
			const { rect: snapped, guides } = resize(rect(297, 300, 400, 200), { left: true }, [
				rect(100, 0, 200, 100)
			]);

			expect(snapped).toMatchObject({ x: 300, width: 397 });
			expect(guides).toContainEqual({ orientation: 'vertical', position: 300 });
		});

		it('snaps to the left edge of the workspace', () => {
			const { rect: snapped } = resize(rect(6, 300, 400, 200), { left: true });

			expect(snapped).toMatchObject({ x: 0, width: 406 });
		});

		it('snaps to the grid when no edge is near', () => {
			const { rect: snapped } = resize(rect(101, 300, 400, 200), { left: true });

			expect(snapped).toMatchObject({ x: 104, width: 397 });
		});
	});

	describe('the bottom edge', () => {
		it('snaps to the top edge of another window', () => {
			const { rect: snapped, guides } = resize(rect(100, 100), { bottom: true }, [
				rect(500, 305, 200, 100)
			]);

			expect(snapped).toMatchObject({ y: 100, height: 205 });
			expect(guides).toContainEqual({ orientation: 'horizontal', position: 305 });
		});

		it('snaps to the bottom edge of the workspace', () => {
			const { rect: snapped, guides } = resize(rect(100, 300, 300, 296), { bottom: true });

			expect(snapped).toMatchObject({ height: 300 });
			expect(guides).toContainEqual({ orientation: 'horizontal', position: 600 });
		});

		it('snaps to the grid when no edge is near', () => {
			const { rect: snapped } = resize(rect(100, 100, 300, 203), { bottom: true });

			expect(snapped).toMatchObject({ y: 100, height: 204 });
		});

		it('leaves the left and right edge alone', () => {
			const { rect: snapped } = resize(rect(101, 53, 303, 203), { bottom: true });

			expect(snapped).toMatchObject({ x: 101, width: 303 });
		});
	});

	describe('a corner', () => {
		it('snaps both dragged edges', () => {
			const { rect: snapped } = resize(rect(100, 100, 297, 197), { right: true, bottom: true });

			expect(snapped).toEqual(rect(100, 100, 300, 196));
		});
	});

	describe('the minimum size', () => {
		it('does not snap an edge to a line that makes the window too small', () => {
			const { rect: snapped } = resize(rect(0, 100, 200, 200), { right: true }, [
				rect(195, 400, 100, 100)
			]);

			expect(snapped.width).toBe(200);
		});

		it('takes the next grid line when the nearest one makes the window too small', () => {
			const { rect: snapped } = resize(rect(3, 100, 200, 200), { right: true });

			expect(snapped.width).toBe(205);
		});

		it('keeps the right edge inside a workspace that is narrower than the minimum', () => {
			const { rect: snapped } = snapResize(
				rect(772, 100, 196, 200),
				{ left: false, right: true, bottom: false },
				[],
				{ width: 968, height: 600 },
				minimumSize
			);

			expect(snapped.width).toBe(196);
		});

		it('keeps the bottom edge inside a workspace that is lower than the minimum', () => {
			const { rect: snapped } = snapResize(
				rect(100, 256, 300, 144),
				{ left: false, right: false, bottom: true },
				[],
				{ width: 1000, height: 400 },
				minimumSize
			);

			expect(snapped.height).toBe(144);
		});

		it('does not snap the left edge to a line that makes the window too small', () => {
			const { rect: snapped } = resize(rect(101, 300, 200, 200), { left: true }, [
				rect(6, 400, 100, 100)
			]);

			expect(snapped).toMatchObject({ x: 96, width: 205 });
		});

		it('does the same for the bottom edge', () => {
			const { rect: snapped } = resize(rect(100, 3, 300, 150), { bottom: true });

			expect(snapped.height).toBe(157);
		});
	});
});

describe('every snap', () => {
	let seed = 1;
	function random(low: number, high: number) {
		seed = (seed * 1664525 + 1013904223) % 2 ** 32;
		return low + Math.floor((seed / 2 ** 32) * (high - low + 1));
	}

	it('leaves a window inside the workspace, and above the minimum size when it is resized', () => {
		for (let round = 0; round < 2000; round++) {
			const area = { width: random(400, 1200), height: random(300, 800) };
			const width = random(minimumSize.width, Math.min(500, area.width));
			const height = random(minimumSize.height, Math.min(400, area.height));
			const moving = rect(
				random(0, area.width - width),
				random(0, area.height - height),
				width,
				height
			);
			const others = Array.from({ length: random(0, 3) }, () => {
				const otherWidth = random(minimumSize.width, Math.min(500, area.width));
				const otherHeight = random(minimumSize.height, Math.min(400, area.height));
				return rect(
					random(0, area.width - otherWidth),
					random(0, area.height - otherHeight),
					otherWidth,
					otherHeight
				);
			});
			const results = [
				snapMove(moving, others, area).rect,
				...[{ left: true }, { right: true }, { bottom: true }].map(
					(draggedEdges) =>
						snapResize(
							moving,
							{ left: false, right: false, bottom: false, ...draggedEdges },
							others,
							area,
							minimumSize
						).rect
				)
			];

			for (const snapped of results) {
				expect(snapped.x).toBeGreaterThanOrEqual(0);
				expect(snapped.y).toBeGreaterThanOrEqual(0);
				expect(snapped.x + snapped.width).toBeLessThanOrEqual(area.width);
				expect(snapped.y + snapped.height).toBeLessThanOrEqual(area.height);
			}
			for (const snapped of results.slice(1)) {
				expect(snapped.width).toBeGreaterThanOrEqual(minimumSize.width);
				expect(snapped.height).toBeGreaterThanOrEqual(minimumSize.height);
			}
		}
	});
});
