import type { RunningApp } from './app.ts';

export type Rect = { x: number; y: number; width: number; height: number };
export type Rects = Record<string, Rect>;
export type Measured = { found: Rects; wrapped: string[] };

/**
 * What may change by itself, and in which way: the text of a state is longer or shorter, and the
 * error of a field is where it comes and goes. What is around it stays.
 */
const MAY_CHANGE: Array<{ slot: string; keys: Array<keyof Rect> }> = [
	{ slot: 'state', keys: ['width'] },
	{ slot: 'error', keys: ['x', 'y', 'width', 'height'] }
];

/**
 * The longest values a card and the live badge can take: hours past 99, terabytes, 5 digits of
 * listeners, a count of two digits, and a message much longer than any card is wide. A stream can
 * not run that long in a test, so while the window is measured they stand in the text of the card,
 * and the real ones come back after.
 */
const GROW = `
	const message = 'This message is far longer than any card can show. '.repeat(8);
	for (const line of document.querySelectorAll('li[data-encoder-id] [data-slot="detail"] > p')) {
		const was = line.lastChild.nodeValue;
		line.lastChild.nodeValue = message;
		restore.push(() => (line.lastChild.nodeValue = was));
	}
	const biggest = ['100:00:00', '10,000.0 GB', '12345', '12,345.6 s'];
	for (const row of document.querySelectorAll('li[data-encoder-id] [data-slot="detail"] dl')) {
		row.querySelectorAll('dd').forEach((value, index) => {
			const was = value.firstChild.nodeValue;
			value.firstChild.nodeValue = biggest[index];
			restore.push(() => (value.firstChild.nodeValue = was));
		});
	}
	const badge = document.querySelector('[data-slot="live-count"] > span');
	if (badge) {
		const was = badge.firstChild.nodeValue;
		badge.firstChild.nodeValue = was.replace(/\\d+/, '16');
		restore.push(() => (badge.firstChild.nodeValue = was));
	}
`;

/** Every element that is not in a slot or a button, and each slot and button itself, by its path, with where it is. */
const measureScript = (grow: boolean) => `
	const scope = arguments[0] ? document.querySelector('[data-window-id="' + arguments[0] + '"]') : document;
	const restore = [];
	${grow ? GROW : ''}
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
	const wrapped = [...scope.querySelectorAll('li[data-encoder-id] [data-slot="detail"]')]
		.filter((detail) => detail.scrollHeight > detail.clientHeight)
		.map((detail) => detail.closest('li').dataset.encoderId);
	restore.forEach((undo) => undo());
	return { found, wrapped };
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
export const measure = async (app: RunningApp, windowId?: string): Promise<Rects> =>
	(await app.ui.executeScript<Measured>(measureScript(false), windowId)).found;

/**
 * The same, with the longest values in the cards and the live badge: what is where then, and the
 * cards whose second row wraps to a second line.
 */
export const measureGrown = (app: RunningApp, windowId?: string): Promise<Measured> =>
	app.ui.executeScript<Measured>(measureScript(true), windowId);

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
 * What is cut off on a card: a button that is not inside it, a second row that does not fit on its
 * one line (it wraps, and the rest is hidden), and a second row that is cut short without its
 * tooltip having all of it.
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
			// What does not fit is read in full in the tooltip of the row.
			const plain = (text) => text.replace(/[\\s·]/g, '');
			const line = detail.firstElementChild;
			if (line.scrollWidth > line.clientWidth + 0.5 && !plain(detail.title).includes(plain(line.textContent))) {
				cut.push(id + ': the second row is cut off, and its tooltip does not have all of it');
			}
		}
		return cut;
	`);
