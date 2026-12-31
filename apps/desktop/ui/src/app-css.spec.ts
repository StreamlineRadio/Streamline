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

	// The large forbidden sign is too loud: a control that is off has no-drop, in the app's own
	// components as in the ones plugins get.
	it('has no control left with the not-allowed cursor', () => {
		const components = import.meta.glob<string>(
			['./**/*.svelte', '../../../../{modules/*,sdk/js/components}/src/**/*.svelte'],
			{ query: '?raw', import: 'default', eager: true }
		);
		const sources = Object.entries({ ...components, 'app.css': appCss });

		expect(sources.length).toBeGreaterThan(20);
		expect(sources.filter(([, source]) => source.includes('not-allowed'))).toEqual([]);
	});
});
