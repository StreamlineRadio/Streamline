import { afterEach, describe, expect, it } from 'vitest';
import { getLocale, overwriteGetLocale } from './paraglide/runtime.js';
import {
	addErrorToasts,
	changeErrorToast,
	deleteFailureToasts,
	folderErrorToast,
	loadErrorToast,
	locateErrorToasts,
	skippedToasts,
	undoSongsErrorToast,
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
		['nl', 'noDeck', 'Er is geen deck in deze layout, dus er kan geen nummer laden.'],
		['en', 'deckGone', "The deck went away before So What was in it, so the song didn't load."],
		[
			'nl',
			'deckGone',
			'Het deck verdween voordat So What erin zat, dus het nummer is niet geladen.'
		]
	])('says in %s why no deck took the song when the host says %s', (locale, kind, expected) => {
		overwriteGetLocale(() => locale as 'en' | 'nl');

		expect(loadErrorToast({ kind }, 'So What').text).toBe(expected);
	});
});

describe('why Undo leaves a moved folder where it is', () => {
	const detectLocale = getLocale;

	afterEach(() => overwriteGetLocale(detectLocale));

	it.each([
		['en', 'folderGone', '"Live" can\'t go back, because it isn\'t there any more.'],
		[
			'en',
			'parentGone',
			'"Live" can\'t go back, because the folder it was in isn\'t there any more.'
		],
		[
			'en',
			'nameTaken',
			'"Live" can\'t go back, because another folder in its old place has that name now.'
		],
		[
			'en',
			'notAllThere',
			'"Live" can\'t be split off again, because the merged folder or a subfolder of it was moved, renamed or deleted.'
		],
		[
			'en',
			'stillAdding',
			'"Live" can\'t be split off again, because more songs were added to it after the merge.'
		],
		['nl', 'folderGone', '"Live" kan niet terug, want die map is er niet meer.'],
		['nl', 'parentGone', '"Live" kan niet terug, want de map waar hij in zat is er niet meer.'],
		[
			'nl',
			'nameTaken',
			'"Live" kan niet terug, want op zijn oude plek heeft nu een andere map die naam.'
		],
		[
			'nl',
			'notAllThere',
			'"Live" kan niet meer worden afgesplitst, want de samengevoegde map of een submap ervan is verplaatst, hernoemd of verwijderd.'
		],
		[
			'nl',
			'stillAdding',
			'"Live" kan niet meer worden afgesplitst, want er zijn na het samenvoegen nog nummers aan toegevoegd.'
		]
	])('says in %s that it is %s', (locale, problem, text) => {
		overwriteGetLocale(() => locale as 'en' | 'nl');

		expect(folderErrorToast({ kind: 'folderCannotGoBack', name: 'Live', problem }, 'No.')).toEqual({
			kind: 'warning',
			text
		});
	});

	it('says the general text for a reason it does not know', () => {
		overwriteGetLocale(() => 'en');

		expect(
			folderErrorToast({ kind: 'folderCannotGoBack', name: 'Live', problem: 'new' }, 'No.')
		).toEqual({ kind: 'error', text: 'No.' });
	});
});

describe('why Undo leaves songs where they are', () => {
	const detectLocale = getLocale;

	afterEach(() => overwriteGetLocale(detectLocale));

	it.each([
		[
			'en',
			'folderGone',
			'warning',
			"The songs can't go back, because the folder they were in isn't there any more."
		],
		['en', 'nothingToUndo', 'warning', 'There is nothing to undo any more.'],
		['en', 'busy', 'warning', 'Try again in a moment.'],
		['en', 'db', 'error', "Couldn't undo the last change to the songs."],
		[
			'nl',
			'folderGone',
			'warning',
			'De nummers kunnen niet terug, want de map waar ze in zaten is er niet meer.'
		],
		['nl', 'db', 'error', 'Kan de laatste wijziging aan de nummers niet ongedaan maken.']
	])('says in %s why the songs stay when the host says %s', (locale, kind, toastKind, text) => {
		overwriteGetLocale(() => locale as 'en' | 'nl');

		expect(undoSongsErrorToast({ kind })).toEqual({ kind: toastKind, text });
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
		['deckGone', 'warning'],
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

describe('one message for the files that are refused or stay for the same reason', () => {
	const detectLocale = getLocale;

	afterEach(() => overwriteGetLocale(detectLocale));

	const refusedPaths = (count: number, reason: string) =>
		Array.from({ length: count }, (_, i) => ({ path: `/music/${i + 1}`, reason }));
	const stayingSongs = (
		count: number,
		reason: 'inDeck' | 'gone' | 'inUse' | 'noTrash' | 'failed'
	) =>
		Array.from({ length: count }, (_, i) => ({
			songId: `song-${i + 1}`,
			title: `Song ${i + 1}`,
			reason
		}));

	it('says one path or one song as it did, with its own name', () => {
		overwriteGetLocale(() => 'en');

		expect(skippedToasts(refusedPaths(1, 'notFound'))).toEqual([
			{ kind: 'error', text: 'There is nothing at /music/1.' }
		]);
		expect(deleteFailureToasts(stayingSongs(1, 'inDeck'))).toEqual([
			{ kind: 'warning', text: 'Song 1 is in a deck, so its file stays.' }
		]);
	});

	it.each([
		[
			'notHandedOver',
			"4 paths weren't picked or dropped, so they aren't added: /music/1, /music/2, /music/3 and 1 more.",
			'warning'
		],
		[
			'networkPath',
			'4 paths are on the network. Give them a drive letter first, then add those: /music/1, /music/2, /music/3 and 1 more.',
			'warning'
		],
		['notFound', 'There is nothing at 4 paths: /music/1, /music/2, /music/3 and 1 more.', 'error'],
		['notAudio', "4 paths aren't audio files: /music/1, /music/2, /music/3 and 1 more.", 'warning'],
		[
			'unreadable',
			"4 paths can't be read. Check that you are allowed to open them: /music/1, /music/2, /music/3 and 1 more.",
			'error'
		]
	])('says 4 paths refused as %s in one message', (reason, text, kind) => {
		overwriteGetLocale(() => 'en');

		expect(skippedToasts(refusedPaths(4, reason))).toEqual([{ kind, text }]);
	});

	it.each([
		[
			'inDeck',
			'4 songs are in a deck, so their files stay: Song 1, Song 2, Song 3 and 1 more.',
			'warning'
		],
		[
			'gone',
			'4 songs have no file to delete any more: Song 1, Song 2, Song 3 and 1 more.',
			'error'
		],
		[
			'inUse',
			'4 songs are open in another program, so their files stay: Song 1, Song 2, Song 3 and 1 more.',
			'warning'
		],
		[
			'noTrash',
			'The drives of 4 songs have no trash, so their files stay: Song 1, Song 2, Song 3 and 1 more.',
			'warning'
		],
		['failed', "Couldn't delete the files of 4 songs: Song 1, Song 2, Song 3 and 1 more.", 'error']
	] as const)('says 4 files that stay because they are %s in one message', (reason, text, kind) => {
		overwriteGetLocale(() => 'en');

		expect(deleteFailureToasts(stayingSongs(4, reason))).toEqual([{ kind, text }]);
	});

	it.each([
		[2, 'There is nothing at 2 paths: /music/1 and /music/2.'],
		[3, 'There is nothing at 3 paths: /music/1, /music/2 and /music/3.'],
		[1_203, 'There is nothing at 1,203 paths: /music/1, /music/2, /music/3 and 1,200 more.']
	])('names all of %d paths up to 3 and counts the rest', (count, text) => {
		overwriteGetLocale(() => 'en');

		expect(skippedToasts(refusedPaths(count, 'notFound'))).toEqual([{ kind: 'error', text }]);
	});

	it('says 300 files on a drive without a trash in one message', () => {
		overwriteGetLocale(() => 'en');

		expect(deleteFailureToasts(stayingSongs(300, 'noTrash'))).toEqual([
			{
				kind: 'warning',
				text: 'The drives of 300 songs have no trash, so their files stay: Song 1, Song 2, Song 3 and 297 more.'
			}
		]);
	});

	it('says one message for each reason, in the order the reasons come first', () => {
		overwriteGetLocale(() => 'en');
		const refused = [
			{ path: '/a', reason: 'notFound' },
			{ path: '/b', reason: 'notAudio' },
			{ path: '/c', reason: 'notFound' },
			{ path: '/d', reason: 'notAudio' },
			{ path: '/e', reason: 'notFound' }
		];

		expect(skippedToasts(refused).map(({ text }) => text)).toEqual([
			'There is nothing at 3 paths: /a, /c and /e.',
			"2 paths aren't audio files: /b and /d."
		]);
		expect(addErrorToasts({ kind: 'pathsRefused', paths: refused })).toEqual(
			skippedToasts(refused)
		);
		expect(locateErrorToasts({ kind: 'pathsRefused', paths: refused })).toEqual(
			skippedToasts(refused)
		);
	});

	it('says every other reason a path was refused for as one that can not be read', () => {
		overwriteGetLocale(() => 'en');

		expect(
			skippedToasts([
				{ path: '/a', reason: 'somethingNew' },
				{ path: '/b', reason: 'unreadable' }
			]).map(({ text }) => text)
		).toEqual(["2 paths can't be read. Check that you are allowed to open them: /a and /b."]);
	});

	it('says it in Dutch for paths', () => {
		overwriteGetLocale(() => 'nl');

		expect(skippedToasts(refusedPaths(4, 'notFound'))[0].text).toBe(
			'Op 4 paden is niets te vinden: /music/1, /music/2, /music/3 en nog 1.'
		);
		expect(skippedToasts(refusedPaths(3, 'notFound'))[0].text).toBe(
			'Op 3 paden is niets te vinden: /music/1, /music/2 en /music/3.'
		);
	});

	it('says it in Dutch for files that stay', () => {
		overwriteGetLocale(() => 'nl');

		expect(deleteFailureToasts(stayingSongs(1_203, 'noTrash'))[0].text).toBe(
			'De schijven van 1.203 nummers hebben geen prullenbak, dus hun bestanden blijven: Song 1, Song 2, Song 3 en nog 1.200.'
		);
	});
});
