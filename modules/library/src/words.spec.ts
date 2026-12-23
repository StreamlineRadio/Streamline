import { afterEach, describe, expect, it } from 'vitest';
import { getLocale, overwriteGetLocale } from './paraglide/runtime.js';
import { loadErrorText, unreadableText } from './words';

const folders = (count: number) => Array.from({ length: count }, (_, i) => `/music/${i + 1}`);

describe('unreadableText', () => {
	const detectLocale = getLocale;

	afterEach(() => overwriteGetLocale(detectLocale));

	it.each([
		[1, "/music/1 can't be read. Check that you are allowed to open it."],
		[2, "/music/1 and /music/2 can't be read. Check that you are allowed to open them."],
		[3, "/music/1, /music/2 and /music/3 can't be read. Check that you are allowed to open them."],
		[
			4,
			"/music/1, /music/2, /music/3 and 1 more can't be read. Check that you are allowed to open them."
		],
		[
			1_203,
			"/music/1, /music/2, /music/3 and 1,200 more can't be read. Check that you are allowed to open them."
		]
	])('names the first 3 of %d folders and counts the rest', (count, expected) => {
		overwriteGetLocale(() => 'en');

		expect(unreadableText(folders(count))).toBe(expected);
	});

	it.each([
		[1, '/music/1 is niet te lezen. Kijk of je het mag openen.'],
		[3, '/music/1, /music/2 en /music/3 zijn niet te lezen. Kijk of je ze mag openen.'],
		[4, '/music/1, /music/2, /music/3 en nog 1 zijn niet te lezen. Kijk of je ze mag openen.'],
		[
			1_203,
			'/music/1, /music/2, /music/3 en nog 1.200 zijn niet te lezen. Kijk of je ze mag openen.'
		]
	])('says it in Dutch for %d folders', (count, expected) => {
		overwriteGetLocale(() => 'nl');

		expect(unreadableText(folders(count))).toBe(expected);
	});

	it('keeps the order it is given', () => {
		overwriteGetLocale(() => 'en');

		expect(unreadableText(['/music/b', '/music/a'])).toMatch(/^\/music\/b and \/music\/a can't/);
	});
});

describe('loadErrorText', () => {
	const detectLocale = getLocale;

	afterEach(() => overwriteGetLocale(detectLocale));

	it.each([
		[
			'en',
			'playing',
			'Every deck is playing, so none of them will load another song. Pause a song or fade it out first.'
		],
		['en', 'noDeck', 'There is no deck in this layout, so no song can load.'],
		[
			'nl',
			'playing',
			'Alle decks spelen, dus geen van hen laadt een ander nummer. Pauzeer een nummer of fade het eerst uit.'
		],
		['nl', 'noDeck', 'Er is geen deck in deze layout, dus er kan geen nummer laden.']
	])('says in %s why no deck took the song when the host says %s', (locale, kind, expected) => {
		overwriteGetLocale(() => locale as 'en' | 'nl');

		expect(loadErrorText({ kind }, 'So What')).toBe(expected);
	});
});
