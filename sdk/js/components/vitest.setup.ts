import '@testing-library/jest-dom/vitest';

// jsdom has no layout, so it does not ship ResizeObserver, which a compact toast watches.
globalThis.ResizeObserver ??= class {
	observe() {}
	unobserve() {}
	disconnect() {}
};

// jsdom lacks the Web Animations API that Svelte 5 transitions use. This stub ends every animation
// at once, so what `out:` takes away is gone in component tests.
if (!Element.prototype.animate) {
	Element.prototype.animate = () =>
		({
			finished: Promise.resolve(),
			cancel() {},
			play() {},
			pause() {},
			finish() {},
			commitStyles() {},
			set onfinish(finish: () => void) {
				finish();
			}
		}) as unknown as Animation;
}
Element.prototype.getAnimations ??= () => [];

// jsdom has no layout, so there is nothing to scroll.
Element.prototype.scrollIntoView ??= () => {};
