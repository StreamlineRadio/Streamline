import '@testing-library/jest-dom/vitest';

// jsdom has no layout, so it lacks the ResizeObserver behind `bind:clientHeight`.
globalThis.ResizeObserver ??= class {
	observe() {}
	unobserve() {}
	disconnect() {}
};
