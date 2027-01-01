import assert from 'node:assert/strict';
import { copyFile, mkdir, readFile, rename, rm, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { silentWav } from './silent-wav.ts';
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

	const inWindow = (windowId: string, selector: string) =>
		`[data-window-id="${windowId}"] ${selector}`;

	/** Turns "Show only songs that can't play" on or off from the menu with the three dots. */
	const chooseOnlyMarked = async (windowId: string) => {
		await app.ui.click(inWindow(windowId, 'button[title="Menu"]'));
		await app.ui.click(inWindow(windowId, '[role="menuitemcheckbox"]'));
	};

	/** The names of the files of the rows of a window, from the top. Not from `rows`: its keys come in any order. */
	const namesIn = (windowIndex: number) =>
		app.ui.executeScript<string[]>(
			`return [...document.querySelectorAll('[data-window-id="' + arguments[0] + '"] li button[data-song-row]')]
				.map((row) => row.title.split('/').at(-1).split('.')[0]);`,
			WINDOWS[windowIndex].id
		);

	const waitForNames = (windowIndex: number, names: string[]) =>
		waitUntil(`the songs ${names.join(', ')}`, async () => {
			const shown = await namesIn(windowIndex);
			return shown.join() === names.join();
		});

	/** The texts of the line under the list, and of what an empty list says. */
	const texts = (windowId: string) =>
		app.ui.executeScript<{ status: string; empty: string | null }>(
			`const window = document.querySelector('[data-window-id="' + arguments[0] + '"]');
			return {
				status: window.querySelector('[data-library-status] p').textContent.trim(),
				empty: window.querySelector('[data-library-list] > div p')?.textContent.trim() ?? null
			};`,
			windowId
		);

	/** The count is there once the check of all files, which the menu item starts, is done. */
	const waitForStatus = (windowId: string, status: string) =>
		waitUntil(`the line ${status}`, async () => (await texts(windowId)).status === status);

	/**
	 * Where the parts of the Library are that must not move. Of the text of the line under the list
	 * that is where it starts: its room ends sooner while the button that shows all songs is there.
	 */
	const partPlaces = () =>
		app.ui.executeScript<Partial<Place>[][]>(
			`const place = (element) => {
				const { x, y, width, height } = element.getBoundingClientRect();
				return { x, y, width, height };
			};
			return arguments[0].map((windowId) => {
				const window = document.querySelector('[data-window-id="' + windowId + '"]');
				const { x, y, height } = place(window.querySelector('[data-library-status] p'));
				return [{ x, y, height }, ...[...window.querySelectorAll(
					'input[type="search"], select, button[title="Add files"], button[title="Add a folder"], ' +
					'button[title="Menu"], nav, [data-library-list], [data-library-status], ' +
					'[data-library-status] > :nth-last-child(-n + 2)'
				)].map(place)];
			});`,
			WINDOWS.map(({ id }) => id)
		);

	const clickInPage = (windowId: string, selector: string, text: string, type = 'click') =>
		app.ui.executeScript(
			`const [windowId, selector, text, type] = arguments;
			const found = [...document.querySelectorAll('[data-window-id="' + windowId + '"] ' + selector)]
				.find((element) => element.textContent.trim().startsWith(text));
			const { x, y, width, height } = found.getBoundingClientRect();
			found.dispatchEvent(new MouseEvent(type, {
				bubbles: true, cancelable: true, view: window, button: type === 'click' ? 0 : 2,
				clientX: x + width / 2, clientY: y + height / 2
			}));
			return null;`,
			windowId,
			selector,
			text,
			type
		);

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

	const MARKED = ['cut off', 'fixture', 'gone', 'zeros'];
	/** The names of every song, in the order of the list. */
	let order: string[];
	/** Those of these songs, in the order of the list. */
	const inOrder = (names: string[]) => order.filter((name) => names.includes(name));

	it("shows only the songs that can't play from the menu, in each window by itself, and nothing moves", async () => {
		const [windowA, windowB] = WINDOWS.map(({ id }) => id);
		await search('');
		order = await waitUntil('every song', async () => {
			const shown = await namesIn(0);
			return shown.length === 7 && shown;
		});
		const places = await partPlaces();

		await chooseOnlyMarked(windowA);

		await waitForNames(0, inOrder(MARKED));
		await waitForStatus(windowA, "4 songs that can't play");
		assert.equal((await texts(windowB)).status, '7 songs');
		assert.deepEqual(await partPlaces(), places);

		await chooseOnlyMarked(windowB);

		await waitForNames(1, inOrder(MARKED));
		assert.deepEqual(await partPlaces(), places);
		const isButtonInItsWindow = await app.ui.executeScript<boolean[]>(
			`return arguments[0].map((windowId) => {
				const window = document.querySelector('[data-window-id="' + windowId + '"]');
				const button = window.querySelector('button[title="Show all songs"]').getBoundingClientRect();
				const frame = window.getBoundingClientRect();
				return button.width > 0 && button.left >= frame.left && button.right <= frame.right &&
					button.top >= frame.top && button.bottom <= frame.bottom;
			});`,
			[windowA, windowB]
		);
		assert.deepEqual(isButtonInItsWindow, [true, true]);
	});

	it('takes a song in as it gets a mark, and out as it loses it', async () => {
		await rename(file('plays'), file('plays elsewhere'));
		await check();

		await waitForNames(0, inOrder([...MARKED, 'plays']));

		await rename(file('plays elsewhere'), file('plays'));
		await check();

		await waitForNames(0, inOrder(MARKED));
	});

	it('searches in those songs, removes them as usual, and then says that every song can play', async () => {
		const [windowA] = WINDOWS.map(({ id }) => id);
		await search('zeros');
		await waitForNames(0, ['zeros']);
		await search('plays');
		await waitUntil('no match', async () => {
			const { empty } = await texts(windowA);
			return empty === "No song that can't play matches this search.";
		});
		await search('');
		await waitForNames(0, inOrder(MARKED));

		await app.ui.click(inWindow(windowA, 'button[title="Menu"]'));
		await clickInPage(windowA, '[role="menuitem"]', 'Select all');
		await waitUntil('four selected songs', async () =>
			(await texts(windowA)).status.startsWith('4 selected')
		);
		await clickInPage(windowA, 'li button[data-song-row]', 'fixture', 'contextmenu');
		await clickInPage(windowA, '[role="menuitem"]', 'Remove from the library');
		await waitUntil('the question', () =>
			app.ui.executeScript<boolean>('return document.querySelector(\'[role="dialog"]\') !== null;')
		);
		await app.ui.executeScript(
			`[...document.querySelectorAll('[role="dialog"] button')]
				.find((button) => button.textContent.trim() === 'Remove from the library').click();
			return null;`
		);

		await waitUntil('no song with a mark', async () => {
			const { status, empty } = await texts(windowA);
			return status === "0 songs that can't play" && empty === 'Every song here can play.';
		});
		await app.ui.click(inWindow(windowA, 'button[title="Show all songs"]'));
		await waitForNames(0, inOrder(['damaged', 'plays', 'worsens']));
		assert.equal((await texts(windowA)).status, '3 songs');
	});
});

/** Long enough to turn the filter on and off while it lasts. */
const STALL_MS = 8_000;

for (const { language, locale, checking, found } of [
	{
		language: 'en',
		locale: 'en_US.UTF-8',
		checking: 'Checking files: 400 of 503',
		found: "1 song that can't play"
	},
	{
		language: 'nl',
		locale: 'nl_NL.UTF-8',
		checking: 'Bestanden controleren: 400 van 503',
		found: '1 nummer dat niet afspeelt'
	}
]) {
	describe(`the line under the list of the smallest Library, in ${language}`, () => {
		const LIBRARY = '[data-window-id="library"]';
		let app: RunningApp;
		let bulk: string;

		const add = async (folder: string) => {
			await app.inspect.call('drop_files', { paths: [folder] });
			await app.inspect.call('rpc', {
				command: 'library_add',
				args: {
					request: {
						paths: [folder],
						folderId: ALL_MEDIA,
						beforeEntryId: null,
						keepSubfolders: false,
						asFolders: false,
						choices: []
					}
				}
			});
		};

		/** Where the text of the line starts, and where the other parts of the line and the list are. */
		const places = () =>
			app.ui.executeScript<Partial<Place>[]>(
				`const place = (element) => {
					const { x, y, width, height } = element.getBoundingClientRect();
					return { x, y, width, height };
				};
				const library = document.querySelector(arguments[0]);
				const { x, y, height } = place(library.querySelector('[data-library-status] p'));
				return [{ x, y, height }, ...[...library.querySelectorAll(
					'[data-library-list], [data-library-status], [data-library-status] > div'
				)].map(place)];`,
				LIBRARY
			);

		const line = () =>
			app.ui.executeScript<{ text: string; isFiltered: boolean; canStop: boolean }>(
				`const status = document.querySelector(arguments[0] + ' [data-library-status]');
				return {
					text: status.querySelector('p').textContent.trim(),
					isFiltered: status.querySelector(':scope > button') !== null,
					canStop: status.querySelector(':scope > div button') !== null
				};`,
				LIBRARY
			);

		const emptyText = () =>
			app.ui.executeScript<string | null>(
				`return document.querySelector(arguments[0] + ' [data-library-list] > div p')
					?.textContent.trim() ?? null;`,
				LIBRARY
			);

		const toggle = async () => {
			const { isFiltered } = await line();
			await app.ui.click(`${LIBRARY} button[title="Menu"]`);
			await app.ui.click(`${LIBRARY} [role="menuitemcheckbox"]`);
			await waitUntil('the filter to turn', async () => (await line()).isFiltered !== isFiltered);
		};

		before(
			async () => {
				app = await startApp({
					environment: { ...ENVIRONMENT, LANGUAGE: language, LC_ALL: locale }
				});
				await app.inspect.call('rpc', {
					command: 'layout_save',
					args: {
						layout: {
							id: 'main',
							name: 'Main',
							isActive: true,
							createdAt: 0,
							updatedAt: 0,
							instances: [
								{
									id: 'library',
									moduleId: 'streamline.library',
									title: 'Library',
									x: 20,
									y: 20,
									width: 200,
									height: 150,
									zIndex: 1,
									minimized: false,
									settingsJson: '{}'
								}
							]
						}
					}
				});
				await app.ui.reload();
				const few = path.join(app.dataDir, 'few');
				bulk = path.join(app.dataDir, 'bulk');
				const song = silentWav(0.1);
				for (const [folder, count] of [
					[few, 3],
					[bulk, 500]
				] as const) {
					await mkdir(folder);
					for (let index = 0; index < count; index++) {
						await writeFile(path.join(folder, `${count}-${index}.wav`), song);
					}
				}
				await add(few);
				await waitUntil('the three songs', async () => (await line()).text.startsWith('3 '));
			},
			{ timeout: 120_000 }
		);

		after(async () => {
			await app?.stop();
		});

		it('keeps its text and buttons in place with the filter on, also while songs are added', async () => {
			const idle = await places();
			await toggle();
			assert.deepEqual(await places(), idle);
			await toggle();
			assert.deepEqual(await places(), idle);

			await add(bulk);
			await app.inspect.call('stall_db_writer', { ms: STALL_MS });
			await waitUntil('the add', async () => (await line()).canStop);
			assert.deepEqual(await places(), idle);
			await toggle();
			assert.equal((await line()).canStop, true);
			assert.deepEqual(await places(), idle);
			await toggle();
			assert.deepEqual(await places(), idle);
		});

		it('lists a song that was deleted outside and was never in view, once the filter is on', async () => {
			await waitUntil('the add to be done', async () => {
				const { text, canStop } = await line();
				return !canStop && text.startsWith('503 ');
			});
			const idle = await places();
			// In the order of the paths it is among the last 100, and in the list far below the view.
			await rm(path.join(bulk, '500-499.wav'));
			// The check waits at the write of what it found, so the line can be read in the middle of it.
			await app.inspect.call('stall_db_writer', { ms: STALL_MS });

			await toggle();

			await waitUntil('the line of the check', async () => (await line()).text === checking);
			assert.deepEqual(await places(), idle);
			assert.equal(await emptyText(), null);
			await waitUntil('the deleted song', async () => (await line()).text === found);
			assert.deepEqual(await places(), idle);
			const titles = await app.ui.executeScript<string[]>(
				`return [...document.querySelectorAll(arguments[0] + ' li button[data-song-row]')]
					.map((row) => row.title.split('/').at(-1));`,
				LIBRARY
			);
			assert.deepEqual(titles, ['500-499.wav']);
		});
	});
}
