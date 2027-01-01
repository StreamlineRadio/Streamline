import assert from 'node:assert/strict';
import { copyFile, mkdir, readFile, rename, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { waitUntil } from './wait.ts';

const ENVIRONMENT = { STREAMLINE_AUDIO_BACKEND: 'null' };
const ALL_MEDIA = 'all-media';
/** The analysis starts 10 s after the app, at the lowest priority. */
const ANALYSIS_TIMEOUT_MS = 50_000;
const FIXTURES = path.resolve(import.meta.dirname, '../../../../fixtures/audio');
/** The bytes of a FLAC up to its first block of tags: its mark, and the block that has its length. */
const FLAC_START_BYTES = 42;
const CANT_PLAY = "Streamline can't play this file.";
const STOPS_EARLY = 'This file is damaged and stops before its end.';
const MISSING = "This file can't be found or read.";
/** The icon that each mark is drawn with. */
const ICONS: Record<string, string> = {
	[CANT_PLAY]: 'file-circle-xmark',
	[STOPS_EARLY]: 'file-circle-xmark',
	[MISSING]: 'circle-exclamation'
};
/** Longer than a row, so the mark lies over it. */
const LONG_TITLE = 'A song with a title that goes on for longer than any row of the Library';

/** One with room, and the smallest that there is, in the compact view. */
const WINDOWS = [
	{ id: 'library-a', width: 480, height: 420, settingsJson: '{}' },
	{ id: 'library-b', width: 200, height: 150, settingsJson: '{"compactView":true}' }
];

const withLength = (text: string) => {
	const length = Buffer.alloc(4);
	length.writeUInt32LE(Buffer.byteLength(text));
	return Buffer.concat([length, Buffer.from(text)]);
};

/**
 * The FLAC of the fixtures with these tags, and with the first part of its audio: 1 is all of it. With
 * less it has the same title, artist and length for the Library, and without any of it there is
 * nothing that a deck can play.
 */
const taggedFlac = async (title: string, { audioPart }: { audioPart: number }) => {
	const fixture = await readFile(path.join(FIXTURES, 'flac.flac'));
	let audioStart = 4;
	for (let isLast = false; !isLast;) {
		isLast = (fixture[audioStart] & 0x80) !== 0;
		audioStart += 4 + fixture.readUIntBE(audioStart + 1, 3);
	}
	const count = Buffer.from([2, 0, 0, 0]);
	const tags = [
		withLength('test'),
		count,
		withLength(`TITLE=${title}`),
		withLength('ARTIST=Someone')
	];
	const tagsBlock = Buffer.concat([Buffer.alloc(4), ...tags]);
	tagsBlock[0] = 0x84;
	tagsBlock.writeUIntBE(tagsBlock.length - 4, 1, 3);
	const audio = fixture.subarray(audioStart);
	return Buffer.concat([
		fixture.subarray(0, FLAC_START_BYTES),
		tagsBlock,
		audio.subarray(0, Math.round(audio.length * audioPart))
	]);
};

/** An MP3 of which the second half is zeros, as a download that stopped leaves it. */
const mp3WithZeros = async () => {
	const fixture = await readFile(path.join(FIXTURES, 'mp3-cbr.mp3'));
	return fixture.fill(0, fixture.length / 2);
};

type Place = { x: number; y: number; width: number; height: number };

interface Row {
	/** The text of its icon. */
	mark: string | null;
	/** The icon that is drawn. */
	icon: string | null;
	tooltip: string;
	isDimmed: boolean;
	/** Of the row, its title, its artist and its length. */
	places: Place[];
}

describe('songs that Streamline cannot play, in the app', () => {
	let app: RunningApp;
	let music: string;

	const rpc = <T>(command: string, args: object) => app.inspect.call<T>('rpc', { command, args });
	const file = (name: string) => path.join(music, `${name}.flac`);

	const items = async () => {
		const page = await rpc<{ items: { songId: string; path: string }[] }>('library_page', {
			folderId: ALL_MEDIA,
			text: '',
			offset: 0
		});
		return page.items;
	};

	/** Has the app look at the files again, as it does when their songs come into view. */
	const check = async () => {
		await rpc('library_check', { songIds: (await items()).map((item) => item.songId) });
	};

	/** The rows of each window, by the names of their files. */
	const rows = () =>
		app.ui.executeScript<Record<string, Row>[]>(
			`const place = (element) => {
				const { x, y, width, height } = element.getBoundingClientRect();
				return { x, y, width, height };
			};
			return arguments[0].map((windowId) => Object.fromEntries(
				[...document.querySelectorAll('[data-window-id="' + windowId + '"] li button[data-song-row]')]
					.map((row) => [row.title.split('/').at(-1).split('.')[0], {
						mark: row.querySelector('[role="img"]')?.getAttribute('aria-label') ?? null,
						icon: row.querySelector('[role="img"] svg')?.getAttribute('data-icon') ?? null,
						tooltip: row.title,
						isDimmed: row.querySelector('.opacity-50') !== null,
						places: [row, ...row.querySelectorAll('.truncate, .tabular-nums')].map(place)
					}])
			));`,
			WINDOWS.map(({ id }) => id)
		);

	const assertIcons = (shown: Record<string, Row>[]) => {
		for (const [name, { mark, icon }] of shown.flatMap((songs) => Object.entries(songs))) {
			assert.equal(icon, mark === null ? null : ICONS[mark], `the icon of ${name}: ${mark}`);
		}
	};

	const waitForMarks = async (marks: Record<string, string | null>, timeoutMs?: number) => {
		const marked = await waitUntil(
			`the marks ${JSON.stringify(marks)}`,
			async () => {
				const shown = await rows();
				const isRight = shown.every((songs) =>
					Object.entries(marks).every(([name, mark]) => songs[name]?.mark === mark)
				);
				return isRight && shown;
			},
			timeoutMs
		);
		assertIcons(marked);
		return marked;
	};

	const search = (text: string) =>
		app.ui.executeScript(
			`const search = document.querySelector('[data-window-id="' + arguments[0] + '"] input[type="search"]');
			search.value = arguments[1];
			search.dispatchEvent(new Event('input', { bubbles: true }));
			return null;`,
			WINDOWS[0].id,
			text
		);

	const placesIn = (shown: Record<string, Row>[], ...names: string[]) =>
		shown.map((songs) => names.map((name) => songs[name].places));

	before(
		async () => {
			app = await startApp({ environment: ENVIRONMENT });
			await rpc('layout_save', {
				layout: {
					id: 'main',
					name: 'Main',
					isActive: true,
					createdAt: 0,
					updatedAt: 0,
					instances: WINDOWS.map((size, index) => ({
						...size,
						moduleId: 'streamline.library',
						title: size.id,
						x: 20 + 500 * index,
						y: 20,
						zIndex: index + 1,
						minimized: false
					}))
				}
			});
			await app.ui.reload();
			music = path.join(app.dataDir, 'music');
			await mkdir(music);
			for (const name of ['damaged', 'gone', 'plays', 'worsens']) {
				const title = name === 'damaged' ? LONG_TITLE : name;
				await writeFile(file(name), await taggedFlac(title, { audioPart: 1 }));
			}
			await writeFile(file('cut off'), await taggedFlac('cut off', { audioPart: 0.5 }));
			await writeFile(path.join(music, 'zeros.mp3'), await mp3WithZeros());
			await copyFile(path.join(FIXTURES, 'bad/not-audio.mp3'), path.join(music, 'fixture.mp3'));
			await app.inspect.call('drop_files', { paths: [music] });
			await rpc('library_add', {
				request: {
					paths: [music],
					folderId: ALL_MEDIA,
					beforeEntryId: null,
					keepSubfolders: false,
					asFolders: false,
					choices: []
				}
			});
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
	});

	it('marks a damaged file that was added, and no song that plays', async () => {
		const shown = await waitForMarks(
			{
				fixture: CANT_PLAY,
				'cut off': STOPS_EARLY,
				zeros: STOPS_EARLY,
				damaged: null,
				gone: null,
				plays: null
			},
			ANALYSIS_TIMEOUT_MS
		);

		for (const songs of shown) {
			assert.equal(songs.fixture.tooltip, `${CANT_PLAY}\n${path.join(music, 'fixture.mp3')}`);
			assert.equal(songs['cut off'].tooltip, `${STOPS_EARLY}\n${file('cut off')}`);
			assert.deepEqual(
				[songs.fixture, songs['cut off'], songs.zeros, songs.plays].map((song) => song.isDimmed),
				[true, true, true, false]
			);
		}
	});

	it('tells a file that stops early from one that does not play, and nothing moves', async () => {
		const names = ['worsens', 'cut off', 'plays'];
		const whole = await waitForMarks({ worsens: null });

		for (const [audioPart, mark] of [
			[0.5, STOPS_EARLY],
			[0, CANT_PLAY],
			[0.6, STOPS_EARLY],
			[1, null]
		] as const) {
			await writeFile(file('worsens'), await taggedFlac('worsens', { audioPart }));
			await check();

			const shown = await waitForMarks({ worsens: mark }, ANALYSIS_TIMEOUT_MS);
			assert.deepEqual(placesIn(shown, ...names), placesIn(whole, ...names), `${mark}`);
		}
	});

	it('marks a song whose file is damaged later next to a missing one, and nothing moves', async () => {
		const before = await waitForMarks({ damaged: null, gone: null, plays: null });
		await writeFile(file('damaged'), await taggedFlac(LONG_TITLE, { audioPart: 0 }));
		await rename(file('gone'), file('elsewhere'));

		await check();

		const marked = await waitForMarks(
			{ damaged: CANT_PLAY, gone: MISSING, plays: null },
			ANALYSIS_TIMEOUT_MS
		);
		const names = ['damaged', 'gone', 'plays'];
		assert.deepEqual(
			before.map((songs) => songs.damaged.places.length),
			[4, 4]
		);
		assert.deepEqual(placesIn(marked, ...names), placesIn(before, ...names));
	});

	it('shows a song that is marked and then goes missing only as missing, until it is back', async () => {
		await rename(file('damaged'), file('damaged elsewhere'));
		await check();
		await waitForMarks({ damaged: MISSING });

		await rename(file('damaged elsewhere'), file('damaged'));
		await check();

		await waitForMarks({ damaged: CANT_PLAY });
	});

	it('takes the mark away once the file is repaired, and nothing moves', async () => {
		const before = await waitForMarks({ damaged: CANT_PLAY });
		await writeFile(file('damaged'), await taggedFlac(LONG_TITLE, { audioPart: 1 }));

		await check();

		const repaired = await waitForMarks({ damaged: null });
		assert.deepEqual(placesIn(repaired, 'damaged', 'plays'), placesIn(before, 'damaged', 'plays'));
		for (const songs of repaired) assert.equal(songs.damaged.isDimmed, false);
	});

	it('draws the icon of the song that a search puts in the row', async () => {
		for (const [name, mark] of [
			['fixture', CANT_PLAY],
			['gone', MISSING],
			['fixture', CANT_PLAY],
			['plays', null],
			['gone', MISSING]
		] as const) {
			await search(name);
			const songs = await waitUntil(`only ${name}`, async () => {
				const [found] = await rows();
				return Object.keys(found).join() === name && found;
			});

			assert.equal(songs[name].mark, mark);
			assertIcons([songs]);
		}
	});
});
