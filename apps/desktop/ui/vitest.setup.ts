import '@testing-library/jest-dom/vitest';

// jsdom has no layout, so it does not ship ResizeObserver, which Svelte's size bindings need.
globalThis.ResizeObserver ??= class {
	observe() {}
	unobserve() {}
	disconnect() {}
};
