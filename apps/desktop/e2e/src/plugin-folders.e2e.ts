import assert from 'node:assert/strict';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { dialogsArePlaced } from './dialogs.ts';
import { COMPILE_TIMEOUT_MS, loadPackage } from './load-module.ts';
import { moduleScript, packModule } from './module-package.ts';
import { taggedSilentWav } from './silent-wav.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const SONG_SECONDS = 1;
const MODULE = 'com.example.folders';
const READER = 'com.example.reader';
const LIBRARY = '[data-window-id="library-a"]';
const TREE = `${LIBRARY} nav[aria-label="Folders"]`;
const SONGS = `${LIBRARY} ul[aria-label="Songs"] li`;

interface Shown {
	/** What the plugin shows: a line per folder, with its songs. */
	list: string;
	answers: Record<number, unknown>;
}

const moduleWindow = (id: string, moduleId: string, x: number, zIndex: number) => ({
	id,
	moduleId,
	title: '',
	x,
	y: 16,
	width: 420,
	height: 420,
	zIndex,
	minimized: false,
	settingsJson: '{}'
});

/** A plugin and the user in the same folders: each sees at once what the other does. */
describe('a plugin that reads and changes the folders of the library', () => {
	let dataDir: string;
	let app: RunningApp;
	let lastId = 0;
	let songIds: string[];
	let show: string;
	let intro: string;
	let news: string;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);
	const inApp = <T>(command: string, args: object) => app.inspect.call<T>('rpc', { command, args });
	const shown = () => waitUntil('the plugin', () => run<Shown | null>('return window.shown;'));

	/** Has the plugin send a command, and gives the answer, or `{refused}` with the reason. */
	const plugin = async <T>(command: string, payload: object) => {
		const id = ++lastId;
		await run(
			`document.querySelector('iframe').contentWindow.postMessage(arguments[0], '*');
			return null;`,
			{ id, command, payload }
		);
		const answers = await waitUntil(`the answer to ${command}`, async () => {
			const { answers } = await shown();
			return id in answers && answers;
		});
		return answers[id] as T;
	};

	const waitForPlugin = (...lines: string[]) =>
		waitUntil(`the plugin to show ${lines.join(' | ')}`, async () => {
			const { list } = await shown();
			return list === lines.join('\n');
		});

	const texts = (selector: string) =>
		run<string[]>(
			'return [...document.querySelectorAll(arguments[0])].map((element) => element.textContent.trim())',
			selector
		);
	const waitForTree = (...names: string[]) =>
		waitUntil(`the Library to show ${names.join(', ')}`, async () => {
			const found = await texts(`${TREE} li`);
			return found.join('|') === ['All media', ...names].join('|');
		});
	const waitForSongs = (...titles: string[]) =>
		waitUntil(`the songs ${titles.join(', ')}`, async () => {
			const rows = await texts(SONGS);
			return rows.length === titles.length && rows.every((row, i) => row.startsWith(titles[i]));
		});

	/** Loads the plugin of `folders.ts`, and opens its window next to the Library. */
	const openBeside = async (moduleId: string, windowId: string, packed: Buffer) => {
		await loadPackage(app, moduleId, packed);
		const instances = [
			moduleWindow('library-a', 'streamline.library', 16, 1),
			moduleWindow(windowId, moduleId, 450, 2)
		];
		await inApp('layout_save', {
			layout: { id: 'e2e', name: 'E2E', isActive: true, createdAt: 0, updatedAt: 0, instances }
		});
		await app.ui.reload();
		await run(
			`window.shown = null;
			window.addEventListener('message', ({ data }) => {
				if (data?.shown) window.shown = data.shown;
			});
			return null;`
		);
		await waitUntil('the plugin', () => run('return window.shown;'), COMPILE_TIMEOUT_MS);
	};

	/** Clicks the middle of a button in the Library window, by its text or its label. */
	const click = async (name: string) => {
		await dialogsArePlaced(app.ui);
		const middle = await waitUntil(`the button ${name}`, () =>
			run<{ x: number; y: number } | null>(
				`const button = [...document.querySelectorAll(arguments[0] + ' button')].find(
					(candidate) =>
						candidate.textContent.trim() === arguments[1] || candidate.ariaLabel === arguments[1]
				);
				if (!button) return null;
				const { x, y, width, height } = button.getBoundingClientRect();
				return { x: x + width / 2, y: y + height / 2 };`,
				LIBRARY,
				name
			)
		);
		await app.ui.clickAt(middle);
	};
	const hasUndo = async () => (await texts(`${LIBRARY} button`)).includes('Undo');
	const entryIds = (folderId: string) =>
		inApp<number[]>('library_entry_ids', { folderId, text: '', offset: 0, count: 10 });

	before(
		async () => {
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			const music = path.join(dataDir, 'music');
			await mkdir(music);
			const paths = ['one', 'two', 'three'].map((name) => path.join(music, `${name}.wav`));
			for (const file of paths) {
				const title = path.basename(file, '.wav');
				await writeFile(file, taggedSilentWav(SONG_SECONDS, title, 'The Artist'));
			}
			app = await startApp({
				dataDir,
				environment: { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: 'en' }
			});
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			const ui = { 'index.js': moduleScript('folders') };
			const packed = packModule(MODULE, ui, { controls: ['streamline:library@1'] });
			await openBeside(MODULE, 'folders-1', packed);
			await plugin('addFiles', { request: { paths, folderId: 'all-media' } });
			songIds = await waitUntil('the songs', async () => {
				const songs = paths.map((file) => ({ path: file }));
				const found = await plugin<({ id: string } | null)[]>('findSongs', { songs });
				return found.every((song) => song !== null) && found.map((song) => song.id);
			});
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	it('makes folders with songs, and the Library shows them', async () => {
		show = await plugin('createFolder', { name: 'Show' });
		intro = await plugin('createFolder', { name: 'Intro', parentId: show });
		news = await plugin('createFolder', { name: 'News' });
		const [one, two, three] = songIds;
		const request = { folderId: intro, songs: [one, 'unknown', two] };
		const [first, unknown] = await plugin<(number | null)[]>('addEntries', { request });
		assert.equal(unknown, null);
		const above = { folderId: intro, songs: [three], beforeId: first };
		await plugin('addEntries', { request: above });

		await waitForPlugin('Show: ', '  Intro: three, one, two', 'News: ');
		await waitForTree('Show', 'News');
		await click('Show the subfolders of Show');
		await waitForTree('Show', 'Intro', 'News');
		await click('Intro');
		await waitForSongs('three', 'one', 'two');
	});

	it('changes the folder that the user has open', async () => {
		const query = { folderId: intro, offset: 0 };
		const page = await plugin<{ entries: { id: number }[] }>('readList', { query });
		const [three, one, two] = page.entries.map(({ id }) => id);
		await plugin('moveEntries', {
			request: { fromFolderId: intro, entries: [two], toFolderId: intro, beforeId: three }
		});
		await plugin('removeEntries', { folderId: intro, entries: [one] });
		await waitForSongs('two', 'three');
		const move = { fromFolderId: intro, entries: [three], toFolderId: news };
		await plugin('moveEntries', { request: move });
		await waitForSongs('two');

		await plugin('renameFolder', { folderId: intro, name: 'Opening' });
		await plugin('moveFolder', { request: { folderId: news, beforeId: show } });
		await waitForTree('News', 'Show', 'Opening');
		await waitForPlugin('News: three', 'Show: ', '  Opening: two');
		const taken = await plugin('renameFolder', { folderId: news, name: 'show' });
		assert.deepEqual(taken, { refused: 'nameTaken' });
	});

	it('follows what the user does there, and leaves them their Undo', async () => {
		assert.equal(await hasUndo(), false);
		await inApp('library_rename_folder', { folderId: news, name: 'Traffic', onClash: 'refuse' });
		await inApp('library_add_to', {
			fromFolderId: intro,
			entryIds: await entryIds(intro),
			toFolderId: news,
			line: null
		});
		await waitForPlugin('Traffic: three, two', 'Show: ', '  Opening: two');

		const toTop = { folderId: intro, parentId: null, line: null, onClash: 'refuse' };
		await inApp('library_move_folder', toTop);
		await waitForPlugin('Traffic: three, two', 'Show: ', 'Opening: two');
		await waitUntil('Undo', hasUndo);
		await plugin('createFolder', { name: 'Jingles', parentId: show });
		await waitForPlugin('Traffic: three, two', 'Show: ', '  Jingles: ', 'Opening: two');
		assert.equal(await hasUndo(), true);
		await click('Undo');
		await waitForPlugin('Traffic: three, two', 'Show: ', '  Opening: two', '  Jingles: ');
	});

	it('leaves the Undo of songs until it takes one of them away', async () => {
		await click('Traffic');
		await waitForSongs('three', 'two');
		const [three, two] = await entryIds(news);
		const toTop = { fromFolderId: news, entryIds: [two], toFolderId: news, line: 0 };
		await inApp('library_move', toTop);
		await waitForSongs('two', 'three');
		await waitUntil('Undo', hasUndo);

		await plugin('addEntries', { request: { folderId: news, songs: songIds.slice(0, 1) } });
		await plugin('moveEntries', {
			request: { fromFolderId: news, entries: [three], toFolderId: news }
		});
		await waitForSongs('two', 'one', 'three');
		assert.equal(await hasUndo(), true);
		await click('Undo');
		await waitForSongs('one', 'three', 'two');
		await waitUntil('no Undo', async () => !(await hasUndo()));

		await inApp('library_move', toTop);
		await waitForSongs('two', 'one', 'three');
		await waitUntil('Undo', hasUndo);
		await plugin('removeEntries', { folderId: news, entries: [two] });
		await waitForSongs('one', 'three');
		await waitUntil('no Undo', async () => !(await hasUndo()));
	});

	it('leaves out the songs that it put back when the user undoes their removal', async () => {
		const putBack = (song: number) =>
			plugin('addEntries', { request: { folderId: news, songs: [songIds[song]] } });
		const remove = async () =>
			inApp('library_remove', { folderId: news, entryIds: await entryIds(news) });

		await remove();
		await waitForSongs();
		await waitUntil('Undo', hasUndo);
		await putBack(0);
		await waitForSongs('one');
		assert.equal(await hasUndo(), true);
		await click('Undo');
		await waitForSongs('three', 'one');
		await waitUntil('no Undo', async () => !(await hasUndo()));

		await remove();
		await waitForSongs();
		await waitUntil('Undo', hasUndo);
		await putBack(0);
		await putBack(2);
		await waitForSongs('one', 'three');
		await waitUntil('no Undo', async () => !(await hasUndo()));
	});

	it('deletes a folder, and the songs stay in the library', async () => {
		await plugin('deleteFolder', { folderId: show });
		await waitForTree('Traffic');
		await waitForPlugin('Traffic: one, three');
		await click('All media');
		await waitUntil('all songs', async () => (await texts(SONGS)).length === songIds.length);
		const query = { folderId: intro, offset: 0 };
		assert.deepEqual(await plugin('readList', { query }), { refused: 'folderGone' });
	});

	it('lets a plugin that may only read the library see the songs, and change nothing', async () => {
		const ui = { 'index.js': moduleScript('folders') };
		const packed = packModule(READER, ui, { reads: ['streamline:library@1'] });
		await openBeside(READER, 'reader-1', packed);
		// Its page reads the songs of each folder with `readList`.
		await waitForPlugin('Traffic: one, three');

		const query = { folderId: 'all-media', text: 'thr', offset: 0 };
		const page = await plugin<{ entries: { song: { title: string } }[] }>('readList', { query });
		const titles = page.entries.map(({ song }) => song.title);
		assert.deepEqual(titles, ['three']);
		const songs = [{ id: songIds[1] }];
		const [found] = await plugin<{ title: string }[]>('findSongs', { songs });
		assert.equal(found.title, 'two');

		const denied = { refused: 'denied' };
		assert.deepEqual(await plugin('createFolder', { name: 'Not this one' }), denied);
		assert.deepEqual(await plugin('removeSongs', { songs: songIds }), denied);
		await waitForTree('Traffic');
	});
});
