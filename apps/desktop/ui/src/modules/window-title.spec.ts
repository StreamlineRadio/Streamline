import { afterEach, describe, expect, it } from 'vitest';
import { overwriteGetLocale } from '../paraglide/runtime.js';
import { windowTitle } from './window-title';

const NO_TITLE = '';

describe('windowTitle', () => {
	afterEach(() => overwriteGetLocale(() => 'en'));

	it('shows a title the window was given as it is, in every language', () => {
		const given = { moduleId: 'deck', title: 'Studio deck' };

		expect(windowTitle(given)).toBe('Studio deck');
		overwriteGetLocale(() => 'nl');
		expect(windowTitle(given)).toBe('Studio deck');
	});

	it('shows the name of the module for a window with no title', () => {
		const names = ['deck', 'library', 'streamline.local-output', 'streamline.encoders'].map(
			(moduleId) => windowTitle({ moduleId, title: NO_TITLE })
		);

		expect(names).toEqual(['Deck', 'Library', 'Local Output', 'Encoders']);
	});

	it('shows that name in the language of the app', () => {
		overwriteGetLocale(() => 'nl');

		const names = ['deck', 'library', 'streamline.local-output', 'streamline.encoders'].map(
			(moduleId) => windowTitle({ moduleId, title: NO_TITLE })
		);

		expect(names).toEqual(['Deck', 'Bibliotheek', 'Lokale uitvoer', 'Encoders']);
	});

	it('shows the id of a module the app has no name for', () => {
		expect(windowTitle({ moduleId: 'acme.visualizer', title: NO_TITLE })).toBe('acme.visualizer');
	});
});
