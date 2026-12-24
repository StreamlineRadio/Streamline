import { afterEach, describe, expect, it, vi } from 'vitest';
import { elementUnderToasts } from './element-under-toasts';

describe('elementUnderToasts', () => {
	afterEach(() => {
		document.body.innerHTML = '';
		vi.restoreAllMocks();
	});

	/** jsdom has no layout, so what is at the point is said here, topmost first. */
	function atThePoint(...elements: Element[]) {
		document.elementsFromPoint = vi.fn(() => elements);
	}

	function moduleWindow() {
		document.body.innerHTML = `
			<section data-window-id="deck-a">
				<div data-deck><span>Song title</span></div>
				<div data-module-toasts><div role="alert"><span>Couldn't load</span></div></div>
			</section>`;
		const query = (selector: string) => document.querySelector(selector)!;
		return {
			title: query('[data-deck] span'),
			toast: query('[role="alert"]'),
			toastText: query('[role="alert"] span'),
			layer: query('[data-module-toasts]')
		};
	}

	it('finds what is under a module toast, as if the toast were not there', () => {
		const { title, toast, toastText, layer } = moduleWindow();
		atThePoint(toastText, toast, layer, title);

		expect(elementUnderToasts(40, 12)).toBe(title);
		expect(document.elementsFromPoint).toHaveBeenCalledWith(40, 12);
	});

	it('finds the same as the page does where there is no toast', () => {
		const { title } = moduleWindow();
		atThePoint(title, document.body);

		expect(elementUnderToasts(40, 80)).toBe(title);
	});

	it('finds nothing where there is nothing but toasts', () => {
		const { toast, layer } = moduleWindow();
		atThePoint(toast, layer);

		expect(elementUnderToasts(40, 12)).toBeNull();
	});
});
