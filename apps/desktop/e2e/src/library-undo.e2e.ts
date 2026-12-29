import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, afterEach, before, beforeEach, describe, it } from 'node:test';
import { isDeepStrictEqual } from 'node:util';
import { startApp, type RunningApp } from './app.ts';
import { dialogsArePlaced } from './dialogs.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { silentWav } from './silent-wav.ts';
import { toastsAreInPlace } from './toasts.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
const STALL_MS = 3_000;
const MANY_SONGS = 5_000;
/** The longest that the page may do nothing else while thousands of songs go back. */
const FREEZE_MS = 1_000;
const ALL_MEDIA = 'all-media';
const LIBRARY = '[data-window-id="library-a"]';
/** A Library as small as it gets. */
const SMALL_LIBRARY = '[data-window-id="library-b"]';
const SONGS = `${LIBRARY} ul[aria-label="Songs"] li`;
const FOLDERS = `${LIBRARY} nav[aria-label="Folders"] button`;
const STATUS = `${LIBRARY} [data-library-status]`;
const UNDO = `${STATUS} button`;
const TOASTS = `${LIBRARY} [data-module-toasts] [role="alert"]`;
const DIALOG = '[role="dialog"]';
const TITLES = ['Ash', 'Birch', 'Cedar', 'Dogwood', 'Elm', 'Fir'];
const PUT_BACK = 'Put the songs back where they were';
const TAKE_OUT = 'Take the added songs out of the folder again';
const TAKE_OUT_FILES = 'Take out again what you added. The files stay on your disk.';

interface Point {
	x: number;
	y: number;
}

type Place = Point & { width: number; height: number };

interface Item {
	entryId: number;
	title: string;
}

describe('Undo of a change to the songs of a list, in the app', () => {
	let app: RunningApp;
	let show: string;
	let pop: string;

	const rpc = <T>(command: string, args: object) => app.inspect.call<T>('rpc', { command, args });

	const itemsOf = async (folderId: string, text = '') =>
		(await rpc<{ items: Item[] }>('library_page', { folderId, text, offset: 0 })).items;

	const titlesOf = async (folderId: string) => (await itemsOf(folderId)).map((item) => item.title);

	const entryIdsOf = (folderId: string) =>
		rpc<number[]>('library_entry_ids', { folderId, text: '', offset: 0, count: 2 ** 32 - 1 });

	const waitForTitles = (folderId: string, titles: string[]) =>
		waitUntil(`the songs ${titles.join(', ')}`, async () =>
			isDeepStrictEqual(await titlesOf(folderId), titles)
		);

	const texts = (selector: string) =>
		app.ui.executeScript<string[]>(
			'return [...document.querySelectorAll(arguments[0])].map((element) => element.textContent.trim())',
			selector
		);

	/** The middle of the element that starts with this text, once it is there. */
	const middleOf = (selector: string, text: string) =>
		waitUntil(`${text} in ${selector}`, () =>
			app.ui.executeScript<Place | null>(
				`const found = [...document.querySelectorAll(arguments[0])]
					.find((element) => element.textContent.trim().startsWith(arguments[1]));
				if (!found) return null;
				const { x, y, width, height } = found.getBoundingClientRect();
				return { x: x + width / 2, y: y + height / 2, width, height };`,
				selector,
				text
			)
		);

	const clickText = async (selector: string, text: string) => {
		await middleOf(selector, text);
		await dialogsArePlaced(app.ui);
		await app.ui.clickAt(await middleOf(selector, text));
	};

	const openFolder = async (name: string) => {
		await clickText(FOLDERS, name);
		await waitUntil(`${name} to open`, async () =>
			(await texts(`${FOLDERS}[aria-current="true"]`)).includes(name)
		);
	};

	/** Where the parts of the window are: they must not move when "Undo" or a message comes and goes. */
	const places = (library = LIBRARY) =>
		app.ui.executeScript<Place[]>(
			`return arguments[1].map((selector) => {
				const { x, y, width, height } = document
					.querySelector(arguments[0] + ' ' + selector)
					.getBoundingClientRect();
				return { x, y, width, height };
			});`,
			library,
			[
				'input[type="search"]',
				'button[title="Menu"]',
				'[data-library-list]',
				'nav[aria-label="Folders"]',
				'[data-library-status]',
				'[data-library-status] p'
			]
		);

	/** Drags with pointer events that the page dispatches itself, as the other library tests do. */
	const drag = (from: Point, to: Point, { ctrlKey = false } = {}) =>
		app.ui.executeScript(
			`const [from, to, ctrlKey] = arguments;
			const dispatch = (type, { x, y }) =>
				(document.elementFromPoint(x, y) ?? document).dispatchEvent(new PointerEvent(type, {
					bubbles: true, cancelable: true, composed: true, view: window,
					pointerId: 7, pointerType: 'mouse', isPrimary: true, ctrlKey: ctrlKey && type === 'pointerup',
					button: 0, buttons: type === 'pointerup' ? 0 : 1, clientX: x, clientY: y
				}));
			const dropSystemMove = (event) => {
				if (event.isTrusted) event.stopImmediatePropagation();
			};
			const nextFrame = () => new Promise((resolve) => requestAnimationFrame(resolve));
			return (async () => {
				window.addEventListener('pointermove', dropSystemMove, true);
				dispatch('pointerdown', from);
				for (let step = 1; step <= 10; step++) {
					dispatch('pointermove', {
						x: from.x + ((to.x - from.x) * step) / 10,
						y: from.y + ((to.y - from.y) * step) / 10
					});
					await nextFrame();
				}
				dispatch('pointerup', to);
				window.removeEventListener('pointermove', dropSystemMove, true);
				return null;
			})();`,
			from,
			to,
			ctrlKey
		);

	const songMenu = async (title: string, ...items: string[]) => {
		await middleOf(SONGS, title);
		await app.ui.executeScript(
			`const found = [...document.querySelectorAll(arguments[0] + ' button')]
				.find((element) => element.textContent.trim().startsWith(arguments[1]));
			const { x, y, width, height } = found.getBoundingClientRect();
			found.dispatchEvent(new MouseEvent('contextmenu', {
				bubbles: true, cancelable: true, view: window, button: 2,
				clientX: x + width / 2, clientY: y + height / 2
			}));
			return null;`,
			SONGS,
			title
		);
		for (const item of items) await clickText('[role="menuitem"]', item);
	};

	const select = async (...titles: string[]) => {
		for (const [index, title] of titles.entries()) {
			const middle = await middleOf(SONGS, title);
			await app.ui.clickAt(middle, { modifiers: index === 0 ? [] : ['ctrl'] });
		}
		await waitUntil(
			`${titles.join(', ')} to be selected`,
			async () => (await texts(`${SONGS} button[aria-pressed="true"]`)).length === titles.length
		);
	};

	const waitForUndo = async (title: string) => {
		await waitUntil('the Undo button', async () => (await texts(UNDO))[0] === 'Undo');
		assert.equal(
			await app.ui.executeScript<string>(
				'return document.querySelector(arguments[0]).title;',
				UNDO
			),
			title
		);
	};

	/**
	 * Clicks Undo and waits in the page until it is done. A timer that should run every 10 ms
	 * shows how long the page could do nothing else.
	 */
	const undoInPage = () =>
		app.ui.executeScript<{ doneAfterMs: number; frozenMs: number }>(
			`const undo = document.querySelector(arguments[0]);
			const start = performance.now();
			let last = start;
			let frozenMs = 0;
			undo.click();
			return new Promise((resolve) => {
				const timer = setInterval(() => {
					const now = performance.now();
					frozenMs = Math.max(frozenMs, now - last);
					last = now;
					if (document.querySelector(arguments[0])) return;
					clearInterval(timer);
					resolve({ doneAfterMs: Math.round(now - start), frozenMs: Math.round(frozenMs) });
				}, 10);
			});`,
			UNDO
		);

	const waitForNoUndo = () => waitUntil('Undo to go', async () => (await texts(UNDO)).length === 0);

	const waitForMessage = async (text: string) => {
		await waitUntil('the message', async () =>
			(await texts(TOASTS)).some((message) => message.includes(text))
		);
	};

	const dismissMessage = async () => {
		// While it slides in, its X is outside the window and can't be clicked.
		await toastsAreInPlace(app.ui);
		await app.ui.click(`${TOASTS} button[aria-label="Dismiss"]`);
		await waitUntil('no message', async () => (await texts(TOASTS)).length === 0);
	};

	const addFiles = async (paths: string[], folderId: string, options: object = {}) => {
		await app.inspect.call('drop_files', { paths });
		await rpc('library_add', {
			request: {
				paths,
				folderId,
				beforeEntryId: null,
				keepSubfolders: false,
				asFolders: false,
				choices: [],
				...options
			}
		});
	};

	const createFolder = (name: string) =>
		rpc<string>('library_create_folder', { parentId: null, name });

	before(
		async () => {
			app = await startApp({
				environment: {
					STREAMLINE_AUDIO_BACKEND: 'null',
					LC_ALL: 'en_GB.UTF-8',
					LANGUAGE: 'en'
				}
			});
			const music = path.join(app.dataDir, 'music');
			const many = path.join(app.dataDir, 'many');
			await mkdir(music);
			await mkdir(many);
			for (const title of TITLES) {
				await writeFile(path.join(music, `${title}.wav`), silentWav(1));
			}
			const shortSong = silentWav(0.01);
			for (let index = 0; index < MANY_SONGS; index++) {
				await writeFile(path.join(many, `song-${String(index).padStart(4, '0')}.wav`), shortSong);
			}
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			await rpc('layout_save', {
				layout: {
					id: 'main',
					name: 'Main',
					isActive: true,
					createdAt: 0,
					updatedAt: 0,
					instances: [
						{
							id: 'library-a',
							moduleId: 'streamline.library',
							title: 'library',
							x: 20,
							y: 20,
							width: 600,
							height: 560,
							zIndex: 1,
							minimized: false,
							settingsJson: '{}'
						},
						{
							id: 'library-b',
							moduleId: 'streamline.library',
							title: 'small library',
							x: 640,
							y: 20,
							width: 240,
							height: 224,
							zIndex: 1,
							minimized: false,
							settingsJson: '{}'
						}
					]
				}
			});
			await app.ui.reload();
			await ignoreFocusLossOfTheSystem(app);
			await waitUntil(
				'the folders',
				async () => (await texts(FOLDERS)).includes('All media'),
				SHELL_TIMEOUT_MS
			);
			await addFiles(
				TITLES.map((title) => path.join(music, `${title}.wav`)),
				ALL_MEDIA
			);
			await waitForTitles(ALL_MEDIA, TITLES);
		},
		{ timeout: 180_000 }
	);

	after(async () => {
		await app?.stop();
	});

	it('undoes a drag within All media, with nothing moving', async () => {
		const before = await places();
		const target = await middleOf(SONGS, 'Elm');

		await drag(await middleOf(SONGS, 'Birch'), { x: target.x, y: target.y + target.height / 2 });

		await waitForTitles(ALL_MEDIA, ['Ash', 'Cedar', 'Dogwood', 'Elm', 'Birch', 'Fir']);
		await waitForUndo(PUT_BACK);
		assert.deepEqual(await places(), before);

		await app.ui.click(UNDO);

		await waitForTitles(ALL_MEDIA, TITLES);
		await waitForNoUndo();
		assert.deepEqual(await places(), before);
		assert.deepEqual(await texts(TOASTS), []);
	});

	describe('in folders', () => {
		beforeEach(async () => {
			show = await createFolder('Show');
			pop = await createFolder('Pop');
			for (const [folderId, titles] of [
				[show, ['Ash', 'Birch', 'Cedar', 'Dogwood']],
				[pop, ['Elm', 'Fir']]
			] as const) {
				const items = await itemsOf(ALL_MEDIA);
				await rpc('library_add_to', {
					fromFolderId: ALL_MEDIA,
					entryIds: titles.map((title) => items.find((item) => item.title === title)!.entryId),
					toFolderId: folderId,
					line: null
				});
			}
			await openFolder('Show');
			await middleOf(SONGS, 'Dogwood');
		});

		afterEach(async () => {
			await openFolder('All media');
			for (const folderId of [show, pop]) {
				await rpc('library_delete_folder', { folderId }).catch(() => null);
			}
		});

		/** Undoes with the button or with Ctrl+Z, and checks that both folders are as they were, with the same entries. */
		const undoAndCheck = async (change: () => Promise<void>, title: string) => {
			const before = await places();
			const entriesBefore = [await itemsOf(show), await itemsOf(pop)];
			for (const undo of [() => app.ui.click(UNDO), () => app.ui.press(KEYS.ctrl, 'z')]) {
				await change();
				await waitForUndo(title);
				assert.deepEqual(await places(), before);

				await undo();

				await waitUntil('both folders as they were', async () =>
					isDeepStrictEqual([await itemsOf(show), await itemsOf(pop)], entriesBefore)
				);
				await waitForNoUndo();
				await waitUntil('the rows', async () => (await texts(SONGS)).length === 4);
				assert.deepEqual(await places(), before);
				assert.deepEqual(await texts(TOASTS), []);
			}
		};

		it('undoes a drag of two songs to another folder', async () => {
			await undoAndCheck(async () => {
				await select('Birch', 'Dogwood');
				await drag(await middleOf(SONGS, 'Dogwood'), await middleOf(FOLDERS, 'Pop'));
				await waitForTitles(pop, ['Elm', 'Fir', 'Birch', 'Dogwood']);
				await waitForTitles(show, ['Ash', 'Cedar']);
			}, PUT_BACK);
		});

		it('undoes a drag with Ctrl, which added the song', async () => {
			await undoAndCheck(async () => {
				await drag(await middleOf(SONGS, 'Birch'), await middleOf(FOLDERS, 'Pop'), {
					ctrlKey: true
				});
				await waitForTitles(pop, ['Elm', 'Fir', 'Birch']);
			}, TAKE_OUT);
		});

		it('undoes a row of presses of Alt+Down at once', async () => {
			await undoAndCheck(async () => {
				await select('Ash');
				for (let press = 0; press < 3; press++) await app.ui.press(KEYS.alt, KEYS.down);
				await waitForTitles(show, ['Birch', 'Cedar', 'Dogwood', 'Ash']);
			}, PUT_BACK);
		});

		it('undoes the press of Alt+Down that still runs, and not the change before it', async () => {
			const folders = () => texts(`${LIBRARY} [data-folder-row]`);
			await rpc('library_move_folder', {
				folderId: pop,
				parentId: null,
				line: { beforeFolderId: show },
				onClash: 'refuse'
			});
			await waitForUndo('Put the folder back where it was');
			assert.deepEqual(await folders(), ['Pop', 'Show']);
			const before = await itemsOf(show);
			await select('Ash');

			await app.inspect.call('stall_db_writer', { ms: STALL_MS });
			await app.ui.press(KEYS.alt, KEYS.down);
			await app.ui.press(KEYS.ctrl, 'z');
			assert.deepEqual(await texts(UNDO), ['Undo']);

			await waitForNoUndo();
			assert.deepEqual(await itemsOf(show), before);
			assert.deepEqual(await folders(), ['Pop', 'Show']);
			assert.deepEqual(await texts(TOASTS), []);
		});

		it('undoes "Move to folder"', async () => {
			await undoAndCheck(async () => {
				await songMenu('Birch', 'Move to folder', 'Pop');
				await waitForTitles(pop, ['Elm', 'Fir', 'Birch']);
				await waitForTitles(show, ['Ash', 'Cedar', 'Dogwood']);
			}, PUT_BACK);
		});

		it('undoes "Add to folder"', async () => {
			await undoAndCheck(async () => {
				await songMenu('Birch', 'Add to folder', 'Pop');
				await waitForTitles(pop, ['Elm', 'Fir', 'Birch']);
			}, TAKE_OUT);
		});

		it('undoes "Remove from this folder"', async () => {
			await undoAndCheck(async () => {
				await songMenu('Birch', 'Remove from this folder');
				await clickText(`${DIALOG} button`, 'Remove from this folder');
				await waitForTitles(show, ['Ash', 'Cedar', 'Dogwood']);
			}, 'Put the songs back in the folder');
		});

		it('puts back what it can when a song left the library since, and says so with nothing moving', async () => {
			const extra = path.join(app.dataDir, 'music', 'Gorse.wav');
			await writeFile(extra, silentWav(1));
			await addFiles([extra], show);
			await waitForTitles(show, ['Ash', 'Birch', 'Cedar', 'Dogwood', 'Gorse']);
			const before = await places();
			await select('Birch', 'Gorse');
			await drag(await middleOf(SONGS, 'Birch'), await middleOf(FOLDERS, 'Pop'));
			await waitForTitles(pop, ['Elm', 'Fir', 'Birch', 'Gorse']);
			const gorse = (await itemsOf(pop, 'Gorse')).map(({ entryId }) => entryId);
			await rpc('library_remove_from_library', { folderId: pop, entryIds: gorse });
			await waitForTitles(pop, ['Elm', 'Fir', 'Birch']);
			await waitForUndo(PUT_BACK);

			await app.ui.click(UNDO);

			await waitForTitles(show, ['Ash', 'Birch', 'Cedar', 'Dogwood']);
			await waitForTitles(pop, ['Elm', 'Fir']);
			await waitForMessage("1 song couldn't go back, because it isn't in the library any more.");
			assert.deepEqual(await places(), before);
			await dismissMessage();
		});

		it('leaves the songs where they are and says why when their old folder is gone', async () => {
			await songMenu('Birch', 'Move to folder', 'Pop');
			await waitForTitles(pop, ['Elm', 'Fir', 'Birch']);
			await openFolder('Pop');
			await middleOf(SONGS, 'Birch');
			await rpc('library_delete_folder', { folderId: show });
			await waitForUndo(PUT_BACK);
			const before = await places();

			await app.ui.click(UNDO);

			await waitForMessage(
				"The songs can't go back, because the folder they were in isn't there any more."
			);
			assert.deepEqual(await titlesOf(pop), ['Elm', 'Fir', 'Birch']);
			await waitForNoUndo();
			assert.deepEqual(await places(), before);
			await dismissMessage();
		});
	});

	describe('files that were added', () => {
		const NEW_TITLES = ['Hazel', 'Ivy'];
		let files: string[];

		const folderRows = () => texts(`${LIBRARY} [data-folder-row]`);

		const clickInSmallLibrary = (text: string) =>
			clickText(`${SMALL_LIBRARY} [data-library-status] button`, text);

		const bothPlaces = async () => [await places(), await places(SMALL_LIBRARY)];

		/** The folder of this name at the top of the tree, as the store has it. */
		const folderIdOf = async (name: string) => {
			const entries =
				await app.inspect.call<
					{ instance: string; state: { folders?: { id: string; name: string }[] } }[]
				>('store_dump');
			const library = entries.find((entry) => entry.instance === 'library');
			return library!.state.folders!.find((folder) => folder.name === name)!.id;
		};

		before(async () => {
			const added = path.join(app.dataDir, 'added');
			await mkdir(added);
			files = [];
			for (const title of NEW_TITLES) {
				const file = path.join(added, `${title}.wav`);
				await writeFile(file, silentWav(1));
				files.push(file);
			}
		});

		it('leave the library and the folder they went to, with nothing moving', async () => {
			const show = await createFolder('Show');
			const ash = path.join(app.dataDir, 'music', 'Ash.wav');
			for (const folderId of [ALL_MEDIA, show]) {
				await openFolder(folderId === show ? 'Show' : 'All media');
				const before = await bothPlaces();
				for (const undo of [() => app.ui.click(UNDO), () => app.ui.press(KEYS.ctrl, 'z')]) {
					// Ash was in the library already.
					await addFiles([ash, ...files], folderId);
					await waitForTitles(ALL_MEDIA, [...TITLES, ...NEW_TITLES]);
					await waitForUndo(TAKE_OUT_FILES);
					assert.deepEqual(await bothPlaces(), before);

					await undo();

					await waitForNoUndo();
					assert.deepEqual(await titlesOf(ALL_MEDIA), TITLES);
					assert.deepEqual(await titlesOf(show), []);
					assert.deepEqual(await bothPlaces(), before);
				}
			}
			await openFolder('All media');
			await rpc('library_delete_folder', { folderId: show });
		});

		it('leave again when the add still runs, which ends it, and when it was stopped', async () => {
			await openFolder('All media');
			const before = await bothPlaces();
			for (const isStopped of [false, true]) {
				await addFiles([path.join(app.dataDir, 'many')], ALL_MEDIA);
				await waitUntil('some songs', async () => (await entryIdsOf(ALL_MEDIA)).length > 200);
				await app.inspect.call('stall_db_writer', { ms: STALL_MS });
				await waitUntil('Stop and Undo', async () =>
					isDeepStrictEqual(await texts(UNDO), ['Stop', 'Undo'])
				);
				assert.match((await texts(`${STATUS} p`))[0], /^Adding /);
				assert.deepEqual(await bothPlaces(), before);

				if (isStopped) {
					await clickInSmallLibrary('Stop');
					await waitUntil('the add to stop', async () =>
						isDeepStrictEqual(await texts(UNDO), ['Undo'])
					);
					assert.ok((await entryIdsOf(ALL_MEDIA)).length > TITLES.length);
				}
				await clickInSmallLibrary('Undo');

				await waitForNoUndo();
				assert.deepEqual(await titlesOf(ALL_MEDIA), TITLES);
				assert.deepEqual(await bothPlaces(), before);
			}
		});

		it('leave a folder that the add made and that has something else in it by now, and the window says so', async () => {
			await openFolder('All media');
			await addFiles([path.join(app.dataDir, 'added')], ALL_MEDIA, { asFolders: true });
			await waitForTitles(ALL_MEDIA, [...TITLES, ...NEW_TITLES]);
			const added = await folderIdOf('added');
			await rpc('library_create_folder', { parentId: added, name: 'Mine' });
			await waitForUndo(TAKE_OUT_FILES);
			const before = await bothPlaces();

			await clickInSmallLibrary('Undo');

			await waitUntil('the message', async () =>
				(await texts(`${SMALL_LIBRARY} [data-module-toasts] [role="alert"]`)).some((message) =>
					message.includes('"added" stays, because something else was added to it.')
				)
			);
			await waitForNoUndo();
			assert.deepEqual(await titlesOf(ALL_MEDIA), TITLES);
			assert.deepEqual(await folderRows(), ['added']);
			assert.deepEqual(await bothPlaces(), before);
			await rpc('library_delete_folder', { folderId: added });
		});

		it(`leave the library when there are ${MANY_SONGS}, and the window does not freeze`, async (test) => {
			const big = await createFolder('Big');
			await openFolder('Big');
			await addFiles([path.join(app.dataDir, 'many')], big);
			await waitUntil(
				'the add to end',
				async () =>
					(await entryIdsOf(big)).length === MANY_SONGS &&
					isDeepStrictEqual(await texts(UNDO), ['Undo']),
				50_000
			);

			const { doneAfterMs, frozenMs } = await undoInPage();

			test.diagnostic(`done after ${doneAfterMs} ms, the page froze for ${frozenMs} ms at most`);
			assert.deepEqual(await entryIdsOf(big), []);
			assert.deepEqual(await titlesOf(ALL_MEDIA), TITLES);
			assert.ok(frozenMs < FREEZE_MS, `the page froze for ${frozenMs} ms`);
			await openFolder('All media');
			await rpc('library_delete_folder', { folderId: big });
		});
	});

	describe(`with ${MANY_SONGS} songs`, () => {
		let many: string;
		let other: string;

		before(
			async () => {
				many = await createFolder('Many');
				other = await createFolder('Other');
				await addFiles([path.join(app.dataDir, 'many')], many);
				await waitUntil(
					'every song',
					async () => (await entryIdsOf(many)).length === MANY_SONGS,
					120_000
				);
			},
			{ timeout: 180_000 }
		);

		it('puts them all back at once, and the window does not freeze', async (test) => {
			const entryIds = await entryIdsOf(many);
			const selectAll = async () => {
				await openFolder('Many');
				await clickText(SONGS, 'song-0000');
				await app.ui.press(KEYS.ctrl, 'a');
				await waitUntil('every song to be selected', async () =>
					(await texts(`${STATUS} p`))[0]?.includes('5,000 selected')
				);
			};
			const count = async (folderId: string) => (await entryIdsOf(folderId)).length;
			const dropOnOther = async (ctrlKey: boolean) =>
				drag(await middleOf(SONGS, 'song-0001'), await middleOf(FOLDERS, 'Other'), { ctrlKey });
			const changes: [string, () => Promise<unknown>, () => Promise<boolean>][] = [
				[
					'a move to another folder',
					() => dropOnOther(false),
					async () => (await count(other)) === MANY_SONGS
				],
				[
					'an add to another folder',
					() => dropOnOther(true),
					async () => (await count(other)) === MANY_SONGS
				],
				[
					'a removal from the folder',
					async () => {
						await songMenu('song-0001', 'Remove from this folder');
						await clickText(`${DIALOG} button`, 'Remove from this folder');
					},
					async () => (await count(many)) === 0
				],
				[
					'Alt+Up',
					async () => {
						await app.ui.clickAt(await middleOf(SONGS, 'song-0000'), { modifiers: ['ctrl'] });
						await app.ui.press(KEYS.alt, KEYS.up);
					},
					async () => (await entryIdsOf(many)).at(-1) === entryIds[0]
				]
			];

			for (const [name, change, isDone] of changes) {
				await selectAll();
				await change();
				await waitUntil(name, isDone, SHELL_TIMEOUT_MS);
				await waitUntil('the Undo button', async () => (await texts(UNDO)).length === 1);

				const { doneAfterMs, frozenMs } = await undoInPage();

				test.diagnostic(
					`Undo of ${name}: done after ${doneAfterMs} ms, the page froze for ${frozenMs} ms at most`
				);
				assert.deepEqual(await entryIdsOf(many), entryIds, name);
				assert.equal(await count(other), 0, name);
				assert.ok(frozenMs < FREEZE_MS, `${name}: the page froze for ${frozenMs} ms`);
			}
		});
	});
});
