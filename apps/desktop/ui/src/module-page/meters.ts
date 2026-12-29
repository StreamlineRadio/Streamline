import type { StateSource } from '@streamline/components';
import type { MeterPlace, PageQuestion } from './port-messages';

interface PageMeter {
	element: HTMLElement;
	/** What the window around the page has heard of it. */
	place?: string;
}

/**
 * `hostApi.showMeter`. The window around the page draws the meters, behind the page, and can't look
 * into it. So the page tells where they are.
 */
export class Meters {
	readonly #tell: (id: number, question: PageQuestion) => void;
	/** By the id of the request. */
	readonly #meters = new Map<number, PageMeter>();
	#observer: IntersectionObserver | undefined;
	#animationFrameId = 0;

	constructor(tell: (id: number, question: PageQuestion) => void) {
		this.#tell = tell;
	}

	show(id: number, element: HTMLElement, { instance, interface: name }: StateSource): () => void {
		// The browser knows what of an element shows, also in a list that scrolls. The page is in a
		// frame of another origin, and then the edges only count with the page itself as the root.
		this.#observer ??= new IntersectionObserver((entries) => entries.forEach(this.#look), {
			root: document
		});
		this.#observer.observe(element);
		this.#tell(id, { kind: 'showMeter', source: { instance, interface: name } });
		this.#meters.set(id, { element });
		if (this.#meters.size === 1) this.#watch();
		return () => {
			if (this.forget(id)) this.#tell(id, { kind: 'hideMeter' });
		};
	}

	/** False when there is no such meter. */
	forget(id: number): boolean {
		const wasThere = this.#meters.delete(id);
		if (this.#meters.size === 0) {
			cancelAnimationFrame(this.#animationFrameId);
			this.#observer?.disconnect();
		}
		return wasThere;
	}

	/**
	 * Nothing says that an element moved, so this asks in every animation frame. An observer tells
	 * where an element is once it starts to observe it, and after the browser has laid out the page,
	 * so that costs next to nothing.
	 */
	#watch = () => {
		this.#observer?.disconnect();
		for (const { element } of this.#meters.values()) this.#observer?.observe(element);
		this.#animationFrameId = requestAnimationFrame(this.#watch);
	};

	#look = ({ target, boundingClientRect, intersectionRect }: IntersectionObserverEntry) => {
		const isSeen =
			intersectionRect.width > 0 &&
			intersectionRect.height > 0 &&
			target.checkVisibility({ visibilityProperty: true, opacityProperty: true });
		const place = {
			box: rectOf(boundingClientRect),
			shown: isSeen ? rectOf(intersectionRect) : null
		} satisfies MeterPlace;
		const text = JSON.stringify(place);
		for (const [id, meter] of this.#meters) {
			if (meter.element !== target || meter.place === text) continue;
			if (isSeen && !meter.place) warnOfBackgrounds(target);
			meter.place = text;
			this.#tell(id, { kind: 'moveMeter', place });
		}
	};
}

const rectOf = ({ x, y, width, height }: DOMRectReadOnly) => ({ x, y, width, height });

/** The meter would be there and nobody could see it, which is hard to find out. */
function warnOfBackgrounds(element: Element) {
	for (let around: Element | null = element; around; around = around.parentElement) {
		const { backgroundColor, backgroundImage } = getComputedStyle(around);
		if (backgroundColor === 'rgba(0, 0, 0, 0)' && backgroundImage === 'none') continue;
		console.warn('hostApi.showMeter: this has a background, and the meter is behind it', around);
	}
}
