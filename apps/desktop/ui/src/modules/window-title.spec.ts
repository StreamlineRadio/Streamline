import { afterEach, describe, expect, it } from 'vitest';
import { overwriteGetLocale } from '../paraglide/runtime.js';
import { windowTitle } from './window-title';

const NO_TITLE = '';

describe('windowTitle', () => {
	afterEach(() => overwriteGetLocale(() => 'en'));

	it('shows a title the window was given after the name of its module', () => {
		expect(windowTitle({ moduleId: 'streamline.deck', title: 'A' })).toBe('Deck: A');
		expect(windowTitle({ moduleId: 'streamline.library', title: 'Jingles' })).toBe(
			'Library: Jingles'
		);
	});

	it('shows the name in the language of the app before a title, and the title as it is', () => {
		overwriteGetLocale(() => 'nl');

		expect(windowTitle({ moduleId: 'streamline.library', title: 'Jingles' })).toBe(
			'Bibliotheek: Jingles'
		);
	});

	it('shows the name of the module for a window with no title', () => {
		const names = [
			'streamline.deck',
			'streamline.library',
			'streamline.local-output',
			'streamline.encoders',
			'streamline.microphone'
		].map((moduleId) => windowTitle({ moduleId, title: NO_TITLE }));

		expect(names).toEqual(['Deck', 'Library', 'Local Output', 'Encoders', 'Microphone']);
	});

	it('shows that name in the language of the app', () => {
		overwriteGetLocale(() => 'nl');

		const names = [
			'streamline.deck',
			'streamline.library',
			'streamline.local-output',
			'streamline.encoders',
			'streamline.microphone'
		].map((moduleId) => windowTitle({ moduleId, title: NO_TITLE }));

		expect(names).toEqual(['Deck', 'Bibliotheek', 'Lokale uitvoer', 'Encoders', 'Microfoon']);
	});

	it('shows the name of a plugin in the language of the app, or else in English', () => {
		const jingles = { moduleId: 'com.alice.jingles', title: 'Wide' };
		overwriteGetLocale(() => 'nl');

		expect(windowTitle(jingles, { en: 'Jingles', nl: 'Deuntjes' })).toBe('Deuntjes: Wide');
		expect(windowTitle(jingles, { en: 'Jingles' })).toBe('Jingles: Wide');
	});

	it('shows the id of a module the app has no name for', () => {
		expect(windowTitle({ moduleId: 'acme.visualizer', title: NO_TITLE })).toBe('acme.visualizer');
		expect(windowTitle({ moduleId: 'acme.visualizer', title: 'Wide' })).toBe(
			'acme.visualizer: Wide'
		);
	});
});
