import type { RunningApp } from './app.ts';

export type Rect = { x: number; y: number; width: number; height: number };
export type Rects = Record<string, Rect>;

/**
 * What may change by itself, and in which way: the text of a state is longer or shorter, and the
 * badge of the live count is there or not. What is around them stays.
 */
const MAY_CHANGE: Array<{ slot: string; keys: Array<keyof Rect> }> = [
	{ slot: 'state', keys: ['width'] },
	{ slot: 'live-count', keys: ['x', 'y', 'width', 'height'] }
];

/** Every element that is not in a slot or a button, and each slot and button itself, by its path, with where it is. */
const MEASURE = `
	const rectOf = (element) => {
		const { x, y, width, height } = element.getBoundingClientRect();
		return { x, y, width, height };
	};
	const found = {};
	const walk = (prefix, element, path) => {
		const slot = element.dataset.slot;
		found[prefix + ' ' + (slot ? 'slot ' + slot : element.tagName.toLowerCase()) + ' ' + path.join('.')] =
			rectOf(element);
		if (slot || element.tagName === 'BUTTON') return;
		[...element.children].forEach((child, index) => walk(prefix, child, [...path, index]));
	};
	const walkChildren = (prefix, root) =>
		[...root.children].forEach((child, index) => walk(prefix, child, [index]));
	const list = document.querySelector('ul');
	walkChildren('header', list.previousElementSibling);
	for (const card of list.querySelectorAll('li[data-encoder-id]')) {
		found['card ' + card.dataset.encoderId] = rectOf(card);
		walkChildren('card ' + card.dataset.encoderId, card);
	}
	const dialog = document.querySelector('[role="dialog"]');
	if (dialog) walkChildren('dialog', dialog);
	return found;
`;

/** Everything in `before` that is not where it was, or not the size it was, apart from what may change. */
export const moved = (before: Rects, after: Rects): string[] =>
	Object.entries(before).flatMap(([key, was]) => {
		const now = after[key];
		if (!now) return [`${key} is gone`];
		const free = MAY_CHANGE.find(({ slot }) => key.includes(` slot ${slot} `))?.keys ?? [];
		const differs = (['x', 'y', 'width', 'height'] as const).filter(
			(side) => !free.includes(side) && now[side] !== was[side]
		);
		return differs.length > 0
			? [`${key}: ${JSON.stringify(was)} became ${JSON.stringify(now)}`]
			: [];
	});

/** Where every part of the encoders window, and of a dialog over it, is. */
export const measure = (app: RunningApp): Promise<Rects> => app.ui.executeScript<Rects>(MEASURE);
