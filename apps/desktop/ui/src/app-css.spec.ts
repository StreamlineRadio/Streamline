import { describe, expect, it } from 'vitest';
import appCss from './app.css?raw';

describe('app.css', () => {
	it('lets Tailwind write user-select, which WebKit only knows as -webkit-user-select and the dev server does not prefix', () => {
		expect(appCss).not.toMatch(/(?<!-webkit-)user-select\s*:/);
	});

	it('turns selection off on the body only, so a place that turns it on lets everything inside it be selected', () => {
		expect(appCss).toMatch(/body\s*\{[^}]*select-none/);
		expect(appCss).not.toMatch(/\*\s*\{[^}]*select/);
	});

	it('turns selection on in text fields', () => {
		expect(appCss).toMatch(/input,\s*textarea,\s*\[contenteditable\]\s*\{[^}]*select-text/);
	});
});
