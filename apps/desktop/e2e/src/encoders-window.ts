import type { RunningApp } from './app.ts';

export type Rect = { x: number; y: number; width: number; height: number };
export type Rects = Record<string, Rect>;

/** What may change by itself, and in which way: the text of a state is longer or shorter. What is around it stays. */
const MAY_CHANGE: Array<{ slot: string; keys: Array<keyof Rect> }> = [
	{ slot: 'state', keys: ['width'] }
];

/** Every element that is not in a slot or a button, and each slot and button itself, by its path, with where it is. */
const MEASURE = `
	const scope = arguments[0] ? document.querySelector('[data-window-id="' + arguments[0] + '"]') : document;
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
	const list = scope.querySelector('ul');
	walkChildren('header', list.previousElementSibling);
	for (const card of list.querySelectorAll('li[data-encoder-id]')) {
		found['card ' + card.dataset.encoderId] = rectOf(card);
		walkChildren('card ' + card.dataset.encoderId, card);
	}
	const dialog = document.querySelector(
		(arguments[0] ? '[data-dialog-of="' + arguments[0] + '"] ' : '') + '[role="dialog"]'
	);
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

/**
 * Where every part of the encoders window, and of its dialog, is. With several Encoders
 * windows, say which one by its `data-window-id`.
 */
export const measure = (app: RunningApp, windowId?: string): Promise<Rects> =>
	app.ui.executeScript<Rects>(MEASURE, windowId);

/**
 * The live badge of the header, and how far it is from showing in full: it must lie inside the room
 * the header gives it. Null when it does, a description when it is cut off or is not there.
 */
export const liveBadgeCutOff = (app: RunningApp): Promise<string | null> =>
	app.ui.executeScript<string | null>(`
		const badge = document.querySelector('[data-slot="live-count"] > span');
		if (!badge) return 'there is no live badge';
		const rectOf = (element) => {
			const { left, right, top, bottom } = element.getBoundingClientRect();
			return { left, right, top, bottom };
		};
		const inside = rectOf(badge);
		const group = badge.closest('[data-slot="live-count"]').parentElement;
		const room = rectOf(group);
		const header = rectOf(group.parentElement);
		const cut = (outer) =>
			inside.left < outer.left - 0.5 || inside.right > outer.right + 0.5 ||
			inside.top < outer.top - 0.5 || inside.bottom > outer.bottom + 0.5;
		return cut(room) || cut(header)
			? 'the live badge ' + JSON.stringify(inside) + ' is not inside its room ' + JSON.stringify(room) + ' in the header ' + JSON.stringify(header)
			: null;
	`);

/**
 * What is cut off on a card: a button that is not inside it, and a second row that does not fit on
 * its one line (it wraps, and the rest is hidden).
 */
export const cardPartsCutOff = (app: RunningApp): Promise<string[]> =>
	app.ui.executeScript<string[]>(`
		const cut = [];
		for (const card of document.querySelectorAll('li[data-encoder-id]')) {
			const id = card.dataset.encoderId;
			const outer = card.getBoundingClientRect();
			for (const button of card.querySelectorAll('button')) {
				const { left, right, top, bottom } = button.getBoundingClientRect();
				if (left < outer.left || right > outer.right || top < outer.top || bottom > outer.bottom) {
					cut.push(id + ': the button ' + button.title + ' is not inside the card');
				}
			}
			const detail = card.querySelector('[data-slot="detail"]');
			if (detail.scrollHeight > detail.clientHeight) cut.push(id + ': the second row is on two lines');
		}
		return cut;
	`);
