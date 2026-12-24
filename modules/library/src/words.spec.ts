import { afterEach, describe, expect, it } from 'vitest';
import { getLocale, overwriteGetLocale } from './paraglide/runtime.js';
import {
	addErrorToasts,
	changeErrorToast,
	deleteFailureToasts,
	folderErrorToast,
	loadErrorToast,
	locateErrorToasts,
	unreadableToast
} from './words';

const folders = (count: number) => Array.from({ length: count }, (_, i) => `/music/${i + 1}`);

describe('unreadableToast', () => {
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

		expect(unreadableToast(folders(count))).toEqual({ kind: 'error', text: expected });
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

		expect(unreadableToast(folders(count))).toEqual({ kind: 'error', text: expected });
	});

	it('keeps the order it is given', () => {
		overwriteGetLocale(() => 'en');

		expect(unreadableToast(['/music/b', '/music/a']).text).toMatch(
			/^\/music\/b and \/music\/a can't/
		);
	});
});

describe('loadErrorToast', () => {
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

		expect(loadErrorToast({ kind }, 'So What').text).toBe(expected);
	});
});

describe('the kind of each message', () => {
	const detectLocale = getLocale;

	afterEach(() => overwriteGetLocale(detectLocale));

	it.each([
		['busy', 'warning'],
		['listChanged', 'warning'],
		['nothingToUndo', 'warning'],
		['db', 'error'],
		[undefined, 'error']
	])('says a change that failed with %s as a %s', (kind, expected) => {
		overwriteGetLocale(() => 'en');

		expect(changeErrorToast({ kind }, "Couldn't do it.").kind).toBe(expected);
		expect(changeErrorToast({ kind }, "Couldn't do it.").text).toEqual(expect.any(String));
	});

	it.each([
		['folderNameTaken', 'warning'],
		['folderNameEmpty', 'warning'],
		['folderIntoItself', 'warning'],
		['mergeIntoOuterFolder', 'warning'],
		['folderGone', 'error'],
		['busy', 'warning'],
		['db', 'error']
	])('says a folder change that failed with %s as a %s', (kind, expected) => {
		expect(folderErrorToast({ kind, name: 'Pop', canMerge: true }, "Couldn't.").kind).toBe(
			expected
		);
	});

	it.each([
		['playing', 'warning'],
		['noDeck', 'warning'],
		['noEngine', 'error'],
		['unknownSong', 'error'],
		['db', 'error']
	])('says a song that no deck took, for %s, as a %s', (kind, expected) => {
		expect(loadErrorToast({ kind }, 'So What').kind).toBe(expected);
	});

	it.each([
		['inDeck', 'warning'],
		['inUse', 'warning'],
		['noTrash', 'warning'],
		['gone', 'error'],
		['failed', 'error']
	] as const)('says a file that stays because it is %s as a %s', (reason, expected) => {
		expect(deleteFailureToasts([{ songId: 'a', title: 'A', reason }])[0].kind).toBe(expected);
	});

	it.each([
		['notHandedOver', 'warning'],
		['networkPath', 'warning'],
		['notAudio', 'warning'],
		['notFound', 'error'],
		['unreadable', 'error']
	])(
		'says a path that was refused as %s as a %s, when an add or a locate is refused',
		(reason, expected) => {
			const refusal = { kind: 'pathsRefused', paths: [{ path: '/a', reason }] };

			expect(addErrorToasts(refusal).map(({ kind }) => kind)).toEqual([expected]);
			expect(locateErrorToasts(refusal).map(({ kind }) => kind)).toEqual([expected]);
		}
	);

	it.each([
		['busy', 'warning'],
		['db', 'error']
	])('says an add that failed with %s as a %s', (kind, expected) => {
		expect(addErrorToasts({ kind }).map((said) => said.kind)).toEqual([expected]);
	});

	it('says the folders that can not be read as an error', () => {
		expect(unreadableToast(['/music/a']).kind).toBe('error');
	});
});
