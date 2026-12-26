import { vi } from 'vitest';

export type Box = [x: number, y: number, width: number, height: number];

const MOST_FILLS = 10_000;

/** What was drawn, with the colour it had. jsdom draws nothing itself. */
export class FakeContext {
	fillStyle: unknown = '';
	shadowColor = '';
	shadowBlur = 0;
	readonly fills: { color: unknown; box: Box }[] = [];
	readonly cleared: Box[] = [];
	readonly clips: Box[] = [];
	/** How many times `restore` still has to come. */
	saves = 0;
	#path: Box[] = [];

	fillRect(...box: Box) {
		if (this.fills.length === MOST_FILLS) throw new Error('this goes on and on');
		this.fills.push({ color: this.fillStyle, box });
	}
	clearRect(...box: Box) {
		this.cleared.push(box);
	}
	createLinearGradient(...line: number[]) {
		if (!line.every(Number.isFinite)) throw new TypeError('The provided value is non-finite');
		const stops: [number, string][] = [];
		return { line, stops, addColorStop: (at: number, color: string) => stops.push([at, color]) };
	}
	beginPath() {
		this.#path = [];
	}
	rect(...box: Box) {
		this.#path.push(box);
	}
	roundRect(x: number, y: number, width: number, height: number) {
		this.#path.push([x, y, width, height]);
	}
	clip() {
		this.clips.push(...this.#path);
	}
	save() {
		this.saves++;
	}
	restore() {
		this.saves--;
	}
	scale() {}
	translate() {}

	filledWith = (color: unknown) => this.fills.filter((fill) => fill.color === color);
	forget() {
		for (const list of [this.fills, this.cleared, this.clips]) list.length = 0;
	}
}

/** Every canvas gets this one. */
export function fakeCanvasContext() {
	const context = new FakeContext();
	vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(context as never);
	return context;
}

/** Runs the animation frames by hand, and says how many callbacks waited for each. */
export function fakeAnimationFrames() {
	let waiting: FrameRequestCallback[] = [];
	vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => {
		return waiting.push(callback);
	});
	vi.stubGlobal('cancelAnimationFrame', () => (waiting = []));
	return (now: number) => {
		const callbacks = waiting;
		waiting = [];
		callbacks.forEach((callback) => callback(now));
		return callbacks.length;
	};
}

/** jsdom lays nothing out, so the size and the place come from here. */
export function putAt(element: Element, x: number, y: number, width: number, height: number) {
	element.getBoundingClientRect = () => new DOMRect(x, y, width, height);
}
