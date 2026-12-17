import '@testing-library/jest-dom/vitest';

// jsdom has no layout, so it does not ship ResizeObserver, which Svelte's size bindings need.
globalThis.ResizeObserver ??= class {
	observe() {}
	unobserve() {}
	disconnect() {}
};

// jsdom lacks the Web Animations API that Svelte 5 transitions use; a no-op stub keeps
// `in:`/`out:` transitions from throwing during component tests.
if (!Element.prototype.animate) {
	Element.prototype.animate = () =>
		({
			finished: Promise.resolve(),
			cancel() {},
			play() {},
			pause() {},
			finish() {},
			commitStyles() {},
			onfinish: null
		}) as unknown as Animation;
}
