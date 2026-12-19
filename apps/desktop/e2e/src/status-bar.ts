import type { RunningApp } from './app.ts';

export interface Placement {
	slot: string;
	x: number;
	y: number;
	width: number;
	height: number;
}

export const placements = (app: RunningApp): Promise<Placement[]> =>
	app.ui.executeScript(`
		return [...document.querySelectorAll('[data-slot]')].map((element) => {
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
