import type { RunningApp } from './app.ts';

export interface Placement {
	slot: string;
	x: number;
	y: number;
	width: number;
	height: number;
}

/** The bar and what is in it, not the slots of a module window, which fits itself to the window. */
export const STATUS_BAR_SLOTS = '[data-slot="status-bar"], [data-slot="status-bar"] [data-slot]';

export const placements = (app: RunningApp): Promise<Placement[]> =>
	app.ui.executeScript(`
		return [...document.querySelectorAll(${JSON.stringify(STATUS_BAR_SLOTS)})].map((element) => {
			const { x, y, width, height } = element.getBoundingClientRect();
			return { slot: element.dataset.slot, x, y, width, height };
		});
	`);

export const slotText = (app: RunningApp, slot: string): Promise<string> =>
	app.ui.executeScript(
		`return document.querySelector('[data-slot="${slot}"]')?.textContent?.trim() ?? null;`
	);

/** Everything in `after` that is not where it was in `before`. The text of `growing` may change its own width. */
export const moved = (before: Placement[], after: Placement[], growing: string[] = []): string[] =>
	before.flatMap((was) => {
		const now = after.find((placement) => placement.slot === was.slot);
		if (!now) return [`${was.slot} is gone`];
		const sameSize = now.width === was.width && now.height === was.height;
		const samePlace = now.x === was.x && now.y === was.y;
		const keepsItsSize = sameSize || growing.includes(was.slot);
		return samePlace && keepsItsSize
			? []
			: [`${was.slot}: ${JSON.stringify(was)} became ${JSON.stringify(now)}`];
	});

/** Less than this of overlap is the rounding of the layout. */
const OVERLAP_TOLERANCE_PX = 0.5;

const overlap = (first: Placement, second: Placement): boolean =>
	Math.min(first.x + first.width, second.x + second.width) - Math.max(first.x, second.x) >
		OVERLAP_TOLERANCE_PX &&
	Math.min(first.y + first.height, second.y + second.height) - Math.max(first.y, second.y) >
		OVERLAP_TOLERANCE_PX;

/**
 * What is wrong with the bar: a slot higher than it is on one line (`oneLine` has them), a slot
 * outside the window, or two slots over each other.
 */
export const crowded = (
	placed: Placement[],
	oneLine: Placement[],
	windowWidth: number
): string[] => {
	const problems = placed.flatMap((slot) => {
		const line = oneLine.find((placement) => placement.slot === slot.slot);
		const wraps = line !== undefined && slot.height > line.height;
		const outside = slot.x < 0 || slot.x + slot.width > windowWidth;
		return [
			...(wraps
				? [`${slot.slot} wraps: ${slot.height} px high, ${line.height} px on one line`]
				: []),
			...(outside ? [`${slot.slot} sticks out of the window: ${JSON.stringify(slot)}`] : [])
		];
	});
	const parts = placed.filter(({ slot }) => slot !== 'status-bar');
	for (const [index, first] of parts.entries()) {
		for (const second of parts.slice(index + 1)) {
			if (overlap(first, second)) {
				problems.push(`${first.slot} and ${second.slot} overlap`);
			}
		}
	}
	return problems;
};
