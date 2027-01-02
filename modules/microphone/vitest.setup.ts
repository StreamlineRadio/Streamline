import '@testing-library/jest-dom/vitest';

// jsdom has no layout, so it lacks the ResizeObserver behind `bind:clientHeight`.
globalThis.ResizeObserver ??= class {
	observe() {}
	unobserve() {}
	disconnect() {}
};
Element.prototype.scrollIntoView ??= () => {};

// It has no pointers that an element could capture either.
Element.prototype.setPointerCapture ??= () => {};
