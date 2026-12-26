import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { fakeAnimationFrames, putAt } from '../meters/fake-canvas';
import { Meters } from './meters';
import type { PageQuestion } from './port-messages';

const DECK_A = { instance: 'deck-a', interface: 'streamline:deck@1' };

/** Tells where an element is once it starts to observe it, as that of a browser does. */
class FakeObserver {
	static scrolledTo: DOMRect | undefined;
	readonly #onEntries: IntersectionObserverCallback;
	constructor(onEntries: IntersectionObserverCallback) {
		this.#onEntries = onEntries;
	}
	observe(target: Element) {
		const boundingClientRect = target.getBoundingClientRect();
		const intersectionRect = FakeObserver.scrolledTo ?? boundingClientRect;
		const entry = { target, boundingClientRect, intersectionRect };
		this.#onEntries([entry as IntersectionObserverEntry], this as never);
	}
	disconnect() {}
}

describe('the meters of a page', () => {
	let nextFrame: (now: number) => number;
	let element: HTMLElement;
	let told: [id: number, question: PageQuestion][];
	let meters: Meters;
	let isVisible: boolean;
	const box = { x: 10, y: 20, width: 12, height: 80 };

	beforeEach(() => {
		nextFrame = fakeAnimationFrames();
		FakeObserver.scrolledTo = undefined;
		vi.stubGlobal('IntersectionObserver', FakeObserver);
		isVisible = true;
		HTMLElement.prototype.checkVisibility = () => isVisible;
		element = document.createElement('div');
		putAt(element, 10, 20, 12, 80);
		document.body.append(element);
		told = [];
		meters = new Meters((id, question) => told.push([id, question]));
	});

	afterEach(() => {
		document.body.replaceChildren();
		vi.unstubAllGlobals();
		vi.restoreAllMocks();
	});

	it('tell whose level they show and where they are, and again only when they move', () => {
		meters.show(1, element, DECK_A);
		nextFrame(0);
		nextFrame(16);
		expect(told).toEqual([
			[1, { kind: 'showMeter', source: DECK_A }],
			[1, { kind: 'moveMeter', place: { box, shown: box } }]
		]);

		putAt(element, 10, 30, 12, 80);
		nextFrame(33);
		expect(told).toHaveLength(3);
		expect(told[2][1]).toMatchObject({ place: { box: { ...box, y: 30 } } });
	});

	it('tell which part of them shows, which can be nothing', () => {
		meters.show(1, element, DECK_A);
		FakeObserver.scrolledTo = new DOMRect(10, 20, 12, 30);
		nextFrame(0);
		expect(told.at(-1)![1]).toMatchObject({ place: { box, shown: { ...box, height: 30 } } });

		isVisible = false;
		nextFrame(16);
		expect(told.at(-1)![1]).toMatchObject({ place: { box, shown: null } });

		isVisible = true;
		FakeObserver.scrolledTo = new DOMRect();
		nextFrame(33);
		expect(told.at(-1)![1]).toMatchObject({ place: { shown: null } });
	});

	it('cost nothing once they are gone', () => {
		const hide = meters.show(1, element, DECK_A);
		meters.show(2, element, DECK_A);

		hide();
		hide();
		expect(told.filter(([, { kind }]) => kind === 'hideMeter')).toEqual([
			[1, { kind: 'hideMeter' }]
		]);
		expect(nextFrame(0)).toBe(1);

		expect(meters.forget(2)).toBe(true);
		expect(meters.forget(2)).toBe(false);
		expect(nextFrame(16)).toBe(0);
	});

	it('warn about a background that they are behind', () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		document.body.style.backgroundColor = 'black';
		meters.show(1, element, DECK_A);
		nextFrame(0);
		nextFrame(16);
		document.body.removeAttribute('style');

		expect(warn).toHaveBeenCalledExactlyOnceWith(
			expect.stringContaining('behind it'),
			document.body
		);
	});
});
