import '@testing-library/jest-dom/vitest';

// jsdom has no layout, so there is nothing to scroll.
Element.prototype.scrollIntoView ??= () => {};
