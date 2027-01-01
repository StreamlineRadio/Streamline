import type { ShowToast } from '@streamline/components';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { LiveValue, ModuleInstance, StoreMessage } from '../lib/bindings';
import { HostStore } from '../lib/store.svelte';
import type { WindowSaves } from '../windows/window-settings';
import LibraryWindow from './LibraryWindow.svelte';

const { commands, subscriptions } = vi.hoisted(() => ({
	commands: {
		storeSubscribe: vi.fn(),
		storeAck: vi.fn(),
		pickFiles: vi.fn(),
		pickFolders: vi.fn(),
		libraryPage: vi.fn(),
		libraryAdd: vi.fn(),
		libraryStopImport: vi.fn(),
		libraryEntryIds: vi.fn(),
		libraryMove: vi.fn(),
		libraryMoveByKeys: vi.fn(),
		librarySort: vi.fn(),
		libraryShuffle: vi.fn(),
		libraryCopy: vi.fn(),
		libraryUndoSort: vi.fn(),
		libraryUndoSongs: vi.fn(),
		libraryRemove: vi.fn(),
		libraryCheckAdd: vi.fn(),
		libraryAddTo: vi.fn(),
		libraryRemoveFromLibrary: vi.fn(),
		libraryCreateFolder: vi.fn(),
		libraryRenameFolder: vi.fn(),
		libraryMoveFolder: vi.fn(),
		librarySortFolders: vi.fn(),
		libraryUndoFolders: vi.fn(),
		libraryDeleteFolder: vi.fn(),
		libraryCheck: vi.fn(),
		libraryCheckAll: vi.fn(),
		libraryLocate: vi.fn(),
		libraryDeleteFromDevice: vi.fn(),
		deckLoad: vi.fn()
	},
	subscriptions: [] as { onmessage: (update: unknown) => void }[]
}));

vi.mock('../lib/bindings', () => ({ commands }));
vi.mock('@tauri-apps/api/core', () => ({
	Channel: class {
		onmessage: (payload: unknown) => void = () => {};
	}
}));

const LIBRARY = 'streamline:library@1';
const SETTINGS = 'streamline:settings@1';
const FILE_DROP = 'streamline:file-drop@1';
const ROW_HEIGHT = 44;
const LIST_TOP = 100;
const LIST_HEIGHT = 440;

const entry = (index: number, extra: Record<string, unknown> = {}) => ({
	entryId: index + 1,
	songId: `song-${index}`,
	title: `Song ${index}`,
	artist: null,
	album: null,
	durationSec: 100,
	path: `/music/${index}.mp3`,
	missing: false,
	...extra
});

const importing = (extra: Record<string, unknown> = {}) => ({
	id: 1,
	state: 'adding',
	total: 100,
	done: 10,
	alreadyThere: 0,
	...extra
});

let seq = 0;

async function connectedStore(
	libraryState: Record<string, unknown> = {},
	settings: Record<string, unknown> = { 'library.askBeforeRemovingFromFolder': true }
) {
	const store = new HostStore();
	await store.connect();
	const onUpdate = subscriptions.at(-1)!;
	seq = 0;
	const send = (...messages: Record<string, unknown>[]) =>
		onUpdate.onmessage({
			messages: messages.map((message) => ({ epoch: 1, seq: ++seq, ...message }) as StoreMessage),
			live: []
		});
	send({
		kind: 'snapshot',
		entries: [
			{
				instance: 'library',
				interface: LIBRARY,
				state: { folders: [], revision: 0, imports: [], ...libraryState }
			},
			{ instance: 'host', interface: FILE_DROP, state: { over: null } },
			{ instance: 'host', interface: SETTINGS, state: settings }
		]
	});
	return {
		store,
		libraryPatch: (changes: Record<string, unknown>) => ({
			kind: 'patch',
			instance: 'library',
			interface: LIBRARY,
			changes
		}),
		send,
		live: (values: LiveValue[]) => onUpdate.onmessage({ messages: [], live: values })
	};
}

const libraryWindow = (settingsJson = '{}'): ModuleInstance => ({
	id: 'library-1',
	moduleId: 'streamline.library',
	title: 'Library',
	x: 0,
	y: 0,
	width: 400,
	height: 300,
	zIndex: 1,
	minimized: false,
	settingsJson
});

/** The toasts the library showed in its window. */
const showToast = vi.fn<ShowToast>(() => () => {});

/** Renders the window as the window manager does, with the saves and the toasts it hands over. */
function renderWindow(store: HostStore, settingsJson = '{}', compactView?: boolean) {
	const saves = {
		settingValue: vi.fn<WindowSaves['settingValue']>((key) =>
			key === 'compactView' ? compactView : undefined
		),
		saveSettings: vi.fn<WindowSaves['saveSettings']>(async () => {}),
		saveSingletonSetting: vi.fn<WindowSaves['saveSingletonSetting']>(async () => {})
	};
	render(LibraryWindow, { store, moduleWindow: libraryWindow(settingsJson), saves, showToast });
	return saves;
}

describe('LibraryWindow', () => {
	beforeEach(() => {
		showToast.mockClear();
		subscriptions.length = 0;
		for (const command of Object.values(commands)) {
			command.mockReset();
			command.mockResolvedValue(null);
		}
		commands.libraryAdd.mockResolvedValue({ skipped: [] });
		commands.libraryCheckAdd.mockResolvedValue({ folders: [], hasSubfolders: false, clashes: [] });
		commands.storeSubscribe.mockImplementation(async (onUpdate) => {
			subscriptions.push(onUpdate);
		});
		commands.libraryPage.mockImplementation(
			async (_folderId: string, _text: string, offset: number) => ({
				items: [entry(offset), entry(offset + 1, { title: 'So What', artist: 'Miles Davis' })],
				total: 2
			})
		);
		const rect = (top: number, height: number) =>
			({
				top,
				bottom: top + height,
				left: 0,
				right: 300,
				height,
				width: 300,
				x: 0,
				y: top,
				toJSON: () => ({})
			}) as DOMRect;
		vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (
			this: HTMLElement
		) {
			return this.hasAttribute('data-library-list') ? LIST_HEIGHT : 0;
		});
		vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (
			this: HTMLElement
		) {
			return this.hasAttribute('data-library-list') ? rect(LIST_TOP, LIST_HEIGHT) : rect(0, 0);
		});
		document.elementFromPoint = vi.fn(() => document.querySelector('[data-library-list]'));
		// The library looks through its toasts with this, and jsdom has neither of the two.
		document.elementsFromPoint = (x, y) => {
			const under = document.elementFromPoint(x, y);
			return under ? [under] : [];
		};
	});

	afterEach(() => {
		vi.restoreAllMocks();
	});

	it('lists the items of the library the host pages through', async () => {
		renderWindow((await connectedStore()).store);

		expect(await screen.findByRole('button', { name: /So What/ })).toHaveTextContent('Miles Davis');

		expect(commands.libraryPage).toHaveBeenCalledExactlyOnceWith('all-media', '', 0, false);
	});

	it("asks the host for only the songs that can't play once that is chosen in the menu", async () => {
		renderWindow((await connectedStore()).store);
		await screen.findByRole('button', { name: /So What/ });

		await fireEvent.click(screen.getByRole('button', { name: 'Menu' }));
		await fireEvent.click(
			screen.getByRole('menuitemcheckbox', { name: "Show only songs that can't play" })
		);

		await vi.waitFor(() =>
			expect(commands.libraryPage).toHaveBeenLastCalledWith('all-media', '', 0, true)
		);
		expect(commands.libraryCheckAll).toHaveBeenCalledOnce();
	});

	it('says how far the check of all files is that the host publishes', async () => {
		const { store, send, libraryPatch } = await connectedStore();
		renderWindow(store);
		await screen.findByRole('button', { name: /So What/ });
		await fireEvent.click(screen.getByRole('button', { name: 'Menu' }));
		await fireEvent.click(
			screen.getByRole('menuitemcheckbox', { name: "Show only songs that can't play" })
		);

		send(libraryPatch({ fileCheckDone: 200, fileCheckTotal: 450 }));

		expect(await screen.findByText('Checking files: 200 of 450')).toBeInTheDocument();
	});

	it('draws rows of 44 px with two lines, and rows of 24 px with one line when the window has the compact view', async () => {
		const normal = renderWindow((await connectedStore()).store);
		const normalRow = (await screen.findByRole('button', { name: /So What/ })).closest('li')!;
		expect(normalRow).toHaveStyle({ top: `${ROW_HEIGHT}px`, height: `${ROW_HEIGHT}px` });
		expect(normal.settingValue).toHaveBeenCalledWith('compactView');
		cleanup();

		renderWindow((await connectedStore()).store, '{}', true);
		const compactRow = (await screen.findByRole('button', { name: /So What/ })).closest('li')!;

		expect(compactRow).toHaveStyle({ top: '24px', height: '24px' });
	});

	it('lists again when the host says the library changed, and not for every store message', async () => {
		const { store, send, libraryPatch } = await connectedStore();
		renderWindow(store);
		await screen.findByRole('button', { name: /So What/ });

		send(libraryPatch({ imports: [importing()] }));
		await tick();
		expect(commands.libraryPage).toHaveBeenCalledTimes(1);

		send(libraryPatch({ revision: 1 }));
		await tick();
		await vi.waitFor(() => expect(commands.libraryPage).toHaveBeenCalledTimes(2));
	});

	it('loads a double-clicked item into the deck the host picks, without naming one', async () => {
		renderWindow((await connectedStore()).store);

		await fireEvent.dblClick(await screen.findByRole('button', { name: /So What/ }));

		expect(commands.deckLoad).toHaveBeenCalledExactlyOnceWith('song-1');
	});

	it.each([
		['playing', /Every deck is playing/],
		['noDeck', /There is no deck in this layout/],
		['deckGone', /The deck went away before So What was in it/]
	])(
		'shows a warning toast of the window why no deck loads the item: %s',
		async (kind, expected) => {
			commands.deckLoad.mockRejectedValue({ kind });
			renderWindow((await connectedStore()).store);

			await fireEvent.dblClick(await screen.findByRole('button', { name: /So What/ }));

			await vi.waitFor(() =>
				expect(showToast).toHaveBeenCalledExactlyOnceWith({
					kind: 'warning',
					text: expect.stringMatching(expected)
				})
			);
		}
	);

	it('adds the files the user picks at the bottom, and asks the picker for songs only', async () => {
		commands.pickFiles.mockResolvedValue(['/music/a.mp3']);
		renderWindow((await connectedStore()).store);

		await fireEvent.click(screen.getByRole('button', { name: 'Add files' }));

		await vi.waitFor(() =>
			expect(commands.libraryAdd).toHaveBeenCalledExactlyOnceWith({
				paths: ['/music/a.mp3'],
				folderId: 'all-media',
				beforeEntryId: null,
				keepSubfolders: false,
				asFolders: false,
				folderLine: null,
				choices: []
			})
		);
		const [filters, multiple] = commands.pickFiles.mock.calls[0];
		expect(multiple).toBe(true);
		expect(filters).toEqual([
			{ name: 'Songs', extensions: ['mp3', 'aac', 'm4a', 'flac', 'ogg', 'opus', 'wav'] }
		]);
	});

	it('says which of the picked paths the app left out, and why', async () => {
		commands.pickFolders.mockResolvedValue(['/music/a', '/music/b']);
		commands.libraryAdd.mockResolvedValue({
			skipped: [{ path: '/music/b', reason: 'unreadable' }]
		});
		renderWindow((await connectedStore()).store);

		await fireEvent.click(screen.getByRole('button', { name: 'Add a folder' }));

		await vi.waitFor(() =>
			expect(showToast).toHaveBeenCalledExactlyOnceWith({
				kind: 'error',
				text: expect.stringMatching(/\/music\/b can't be read\./)
			})
		);
	});

	it('adds the folders the user picks at the bottom', async () => {
		commands.pickFolders.mockResolvedValue(['/music/a', '/music/b']);
		renderWindow((await connectedStore()).store);

		await fireEvent.click(screen.getByRole('button', { name: 'Add a folder' }));

		await vi.waitFor(() =>
			expect(commands.libraryAdd).toHaveBeenCalledExactlyOnceWith({
				paths: ['/music/a', '/music/b'],
				folderId: 'all-media',
				beforeEntryId: null,
				keepSubfolders: false,
				asFolders: false,
				folderLine: null,
				choices: []
			})
		);
		expect(commands.pickFolders).toHaveBeenCalledExactlyOnceWith(true);
	});

	it('shows how far an add is that the host publishes, and stops it', async () => {
		const { store } = await connectedStore({ imports: [importing({ id: 5 })] });
		renderWindow(store);

		expect(await screen.findByText('Adding 10 of 100')).toBeInTheDocument();
		await fireEvent.click(screen.getByRole('button', { name: 'Stop' }));

		expect(commands.libraryStopImport).toHaveBeenCalledExactlyOnceWith(5);
	});

	it('says how many songs of an add were there already, also when the whole add came in one batch of messages', async () => {
		const { store, send, libraryPatch } = await connectedStore();
		renderWindow(store);
		await screen.findByRole('button', { name: /So What/ });

		send(
			libraryPatch({ imports: [importing({ state: 'waiting', total: null, done: 0 })] }),
			libraryPatch({ imports: [importing({ total: 3, done: 3, alreadyThere: 2 })] }),
			libraryPatch({ imports: [] })
		);

		await vi.waitFor(() =>
			expect(showToast).toHaveBeenCalledExactlyOnceWith({
				kind: 'info',
				text: '2 of the 3 songs were already in the list. They stay where they are.'
			})
		);
	});

	it('names the folders of an add that could not be read, also when the whole add came in one batch of messages', async () => {
		const { store, send, libraryPatch } = await connectedStore();
		renderWindow(store);
		await screen.findByRole('button', { name: /So What/ });

		send(
			libraryPatch({ imports: [importing({ total: 3, done: 3, unreadable: ['/music/locked'] })] }),
			libraryPatch({ imports: [] })
		);

		await vi.waitFor(() =>
			expect(showToast).toHaveBeenCalledExactlyOnceWith({
				kind: 'error',
				text: expect.stringContaining("/music/locked can't be read.")
			})
		);
	});

	it('adds dropped files at the line above the item they are dropped on', async () => {
		const { store, send } = await connectedStore();
		renderWindow(store);
		await screen.findByRole('button', { name: /So What/ });

		send({
			kind: 'event',
			instance: 'host',
			interface: FILE_DROP,
			event: 'dropped',
			payload: { paths: ['/music/a.mp3'], x: 20, y: LIST_TOP + ROW_HEIGHT + 3, shift: false }
		});

		await vi.waitFor(() =>
			expect(commands.libraryAdd).toHaveBeenCalledExactlyOnceWith({
				paths: ['/music/a.mp3'],
				folderId: 'all-media',
				beforeEntryId: 2,
				keepSubfolders: false,
				asFolders: false,
				folderLine: null,
				choices: []
			})
		);
	});

	it('shows the line where the host says the files are dragged', async () => {
		const { store, live } = await connectedStore();
		renderWindow(store);
		await screen.findByRole('button', { name: /So What/ });

		live([
			{ instance: 'host', interface: FILE_DROP, field: 'over', value: { x: 20, y: LIST_TOP + 10 } }
		]);
		await tick();

		expect(document.querySelector('[data-drop-line]')).toHaveStyle({ top: '0px' });

		live([{ instance: 'host', interface: FILE_DROP, field: 'over', value: null }]);
		await tick();
		expect(document.querySelector('[data-drop-line]')).toBeNull();
	});

	it('shows where dragged folders and files go in the tree of the window under the pointer only', async () => {
		const { store, live } = await connectedStore();
		renderWindow(store);
		renderWindow(store);
		await screen.findAllByRole('button', { name: /So What/ });
		const trees = [...document.querySelectorAll<HTMLElement>('[data-folder-tree]')];
		const allMedia = trees.map((tree) => tree.querySelector('[data-folder-id="all-media"]'));
		const over = (dragged: unknown) => {
			live([
				{ instance: 'host', interface: FILE_DROP, field: 'over', value: { x: 5, y: 5, dragged } }
			]);
			return tick();
		};
		document.elementFromPoint = vi.fn(() => trees[1]);

		await over(null);
		expect(trees[1]).not.toHaveClass('ring-2');
		expect(allMedia[1]).not.toHaveAttribute('data-highlighted');

		await over({ files: true, folders: true });
		expect(trees[1]).toHaveClass('ring-2');
		expect(allMedia[1]).toHaveAttribute('data-highlighted');
		expect(trees[0]).not.toHaveClass('ring-2');
		expect(allMedia[0]).not.toHaveAttribute('data-highlighted');
		for (const list of document.querySelectorAll('[data-library-list]')) {
			expect(list).not.toHaveClass('ring-2');
		}
	});

	it('makes a folder dropped on the empty part of the tree a top-level folder', async () => {
		commands.libraryCheckAdd.mockResolvedValue({
			folders: ['/music/Pop'],
			hasSubfolders: false,
			clashes: []
		});
		const { store, send } = await connectedStore();
		renderWindow(store);
		await screen.findByRole('button', { name: /So What/ });
		document.elementFromPoint = vi.fn(() => document.querySelector('[data-folder-tree]'));

		send({
			kind: 'event',
			instance: 'host',
			interface: FILE_DROP,
			event: 'dropped',
			payload: { paths: ['/music/Pop'], x: 5, y: 5, shift: false }
		});

		await vi.waitFor(() =>
			expect(commands.libraryAdd).toHaveBeenCalledExactlyOnceWith({
				paths: ['/music/Pop'],
				folderId: 'all-media',
				beforeEntryId: null,
				keepSubfolders: false,
				asFolders: true,
				folderLine: null,
				choices: []
			})
		);
	});

	it('ignores a drop that is not what the host sends', async () => {
		const { store, send } = await connectedStore();
		renderWindow(store);
		await screen.findByRole('button', { name: /So What/ });

		send({
			kind: 'event',
			instance: 'host',
			interface: FILE_DROP,
			event: 'dropped',
			payload: { paths: 'a.mp3' }
		});

		expect(commands.libraryAdd).not.toHaveBeenCalled();
	});

	it('shows "Undo" while the host says the list has a sort to undo, and takes it away again', async () => {
		const { store, send, libraryPatch } = await connectedStore();
		renderWindow(store);
		await screen.findByRole('button', { name: /So What/ });
		expect(screen.queryByRole('button', { name: 'Undo' })).not.toBeInTheDocument();

		send(libraryPatch({ undoSortFolderId: 'all-media' }));
		expect(await screen.findByRole('button', { name: 'Undo' })).toBeInTheDocument();
		await fireEvent.click(screen.getByRole('button', { name: 'Undo' }));
		expect(commands.libraryUndoSort).toHaveBeenCalledExactlyOnceWith('all-media');
		send(libraryPatch({ undoSortFolderId: null }));

		await vi.waitFor(() =>
			expect(screen.queryByRole('button', { name: 'Undo' })).not.toBeInTheDocument()
		);
	});

	it('shows "Undo" while the host says the folders have a sort to undo, and undoes that sort', async () => {
		const { store, send, libraryPatch } = await connectedStore();
		renderWindow(store);
		await screen.findByRole('button', { name: /So What/ });

		send(libraryPatch({ undoFolders: 'sort' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Undo' }));
		expect(commands.libraryUndoFolders).toHaveBeenCalledOnce();
		expect(commands.libraryUndoSort).not.toHaveBeenCalled();
		send(libraryPatch({ undoFolders: null }));

		await vi.waitFor(() =>
			expect(screen.queryByRole('button', { name: 'Undo' })).not.toBeInTheDocument()
		);
	});

	it('shows "Undo" while the host says songs that moved can go back, and puts them back', async () => {
		commands.libraryUndoSongs.mockResolvedValue({ missing: 0, leftFolderId: null });
		const { store, send, libraryPatch } = await connectedStore();
		renderWindow(store);
		await screen.findByRole('button', { name: /So What/ });

		send(libraryPatch({ undoSongs: 'move' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Undo' }));
		await vi.waitFor(() => expect(commands.libraryUndoSongs).toHaveBeenCalledOnce());
		expect(commands.libraryUndoSort).not.toHaveBeenCalled();
		send(libraryPatch({ undoSongs: null }));

		await vi.waitFor(() =>
			expect(screen.queryByRole('button', { name: 'Undo' })).not.toBeInTheDocument()
		);
	});

	it('moves the selected song with Alt+Up in the host, as part of a row of presses', async () => {
		commands.libraryMoveByKeys.mockResolvedValue(null);
		commands.libraryEntryIds.mockResolvedValue([1, 2]);
		const { store } = await connectedStore();
		renderWindow(store);
		const song = await screen.findByRole('button', { name: /So What/ });
		await fireEvent.click(song);

		await fireEvent.keyDown(song, { key: 'ArrowUp', altKey: true });

		await vi.waitFor(() =>
			expect(commands.libraryMoveByKeys).toHaveBeenCalledExactlyOnceWith(
				'all-media',
				[2],
				0,
				expect.any(String)
			)
		);
	});

	it('sorts the folders by name in the host, for the top level and for one folder', async () => {
		commands.librarySortFolders.mockResolvedValue(null);
		const folders = [
			{ id: 'pop', name: 'Pop', children: [] },
			{
				id: 'show',
				name: 'Show',
				children: [
					{ id: 'a', name: 'A', children: [] },
					{ id: 'b', name: 'B', children: [] }
				]
			}
		];
		renderWindow((await connectedStore({ folders })).store);

		await fireEvent.contextMenu(screen.getByRole('button', { name: 'All media' }));
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Sort folders by name' }));
		await fireEvent.contextMenu(screen.getByRole('button', { name: 'Show' }));
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Sort subfolders by name' }));

		expect(commands.librarySortFolders.mock.calls).toEqual([[null], ['show']]);
	});

	it('shows no "Undo" for the sort of another list', async () => {
		const { store } = await connectedStore({ undoSortFolderId: 'pop' });
		renderWindow(store);
		await screen.findByRole('button', { name: /So What/ });

		expect(screen.queryByRole('button', { name: 'Undo' })).not.toBeInTheDocument();
	});

	it('sorts the list the way the menu says', async () => {
		renderWindow((await connectedStore()).store);
		await screen.findByRole('button', { name: /So What/ });

		await fireEvent.click(screen.getByRole('button', { name: 'Menu' }));
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Sort all' }));
		await fireEvent.click(screen.getByRole('menuitem', { name: 'File name' }));
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Descending' }));

		expect(commands.librarySort).toHaveBeenCalledExactlyOnceWith(
			'all-media',
			'fileName',
			'descending'
		);
	});

	it('shuffles the list from the menu', async () => {
		renderWindow((await connectedStore()).store);
		await screen.findByRole('button', { name: /So What/ });

		await fireEvent.click(screen.getByRole('button', { name: 'Menu' }));
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Sort all' }));
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Shuffle' }));

		expect(commands.libraryShuffle).toHaveBeenCalledExactlyOnceWith('all-media');
	});

	it('copies what the menu says of the selected song', async () => {
		renderWindow((await connectedStore()).store);
		await fireEvent.contextMenu(await screen.findByRole('button', { name: /So What/ }));

		await fireEvent.click(screen.getByRole('menuitem', { name: 'Copy' }));
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Artist - Title' }));

		expect(commands.libraryCopy).toHaveBeenCalledExactlyOnceWith(
			'all-media',
			[2],
			'artistAndTitle'
		);
	});

	it('removes the selected entries from the library after asking', async () => {
		renderWindow((await connectedStore()).store);
		await screen.findByRole('button', { name: /So What/ });

		await fireEvent.keyDown(screen.getByRole('button', { name: /So What/ }), {
			key: 'a',
			ctrlKey: true
		});
		await fireEvent.contextMenu(screen.getByRole('button', { name: /So What/ }));
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Remove from the library' }));
		await fireEvent.click(
			within(screen.getByRole('dialog')).getByRole('button', { name: 'Remove from the library' })
		);

		await vi.waitFor(() =>
			expect(commands.libraryRemove).toHaveBeenCalledExactlyOnceWith('all-media', [1, 2])
		);
	});
	it('checks the files of the songs in view in the host', async () => {
		renderWindow((await connectedStore()).store);
		await screen.findByRole('button', { name: /So What/ });

		await vi.waitFor(() =>
			expect(commands.libraryCheck).toHaveBeenCalledExactlyOnceWith(['song-0', 'song-1'])
		);
	});

	it('locates the file of a missing song with the file the user picks, one song file only', async () => {
		commands.libraryPage.mockResolvedValue({
			items: [entry(0), entry(1, { title: 'Gone', missing: true })],
			total: 2
		});
		commands.pickFiles.mockResolvedValue(['/moved/1.mp3']);
		commands.libraryLocate.mockResolvedValue(2);
		renderWindow((await connectedStore()).store);

		await fireEvent.contextMenu(await screen.findByRole('button', { name: /Gone/ }));
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Locate file' }));

		await vi.waitFor(() =>
			expect(commands.libraryLocate).toHaveBeenCalledExactlyOnceWith('all-media', 2, '/moved/1.mp3')
		);
		const [filters, multiple] = commands.pickFiles.mock.calls[0];
		expect(multiple).toBe(false);
		expect(filters).toEqual([
			{ name: 'Songs', extensions: ['mp3', 'aac', 'm4a', 'flac', 'ogg', 'opus', 'wav'] }
		]);
		await vi.waitFor(() =>
			expect(showToast).toHaveBeenCalledExactlyOnceWith({
				kind: 'success',
				text: '2 songs work again.'
			})
		);
	});

	it('deletes the files of the selected songs in the host after asking', async () => {
		commands.libraryDeleteFromDevice.mockResolvedValue({
			deleted: 1,
			failed: [],
			removalFailed: false
		});
		renderWindow((await connectedStore()).store);

		await fireEvent.contextMenu(await screen.findByRole('button', { name: /So What/ }));
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Delete from device' }));
		await fireEvent.click(
			within(screen.getByRole('dialog')).getByRole('button', { name: 'Delete' })
		);

		await vi.waitFor(() =>
			expect(commands.libraryDeleteFromDevice).toHaveBeenCalledExactlyOnceWith(
				{ kind: 'entries', folderId: 'all-media', entryIds: [2] },
				false
			)
		);
		await vi.waitFor(() =>
			expect(showToast).toHaveBeenCalledExactlyOnceWith({
				kind: 'success',
				text: '1 file is in the trash.'
			})
		);
	});

	describe('folders', () => {
		const folders = [
			{ id: 'show', name: 'Show', children: [] },
			{ id: 'pop', name: 'Pop', children: [] }
		];

		it('opens on the folder the window had, and keeps the one the user opens', async () => {
			const saves = renderWindow((await connectedStore({ folders })).store, '{"folderId":"pop"}');
			await screen.findByRole('button', { name: /So What/ });
			expect(commands.libraryPage).toHaveBeenCalledWith('pop', '', 0, false);

			await fireEvent.click(screen.getByRole('button', { name: 'Show' }));

			await vi.waitFor(() =>
				expect(commands.libraryPage).toHaveBeenLastCalledWith('show', '', 0, false)
			);
			expect(saves.saveSettings).toHaveBeenCalledExactlyOnceWith({ folderId: 'show' });
		});

		it('opens All media when the folder the window had is gone', async () => {
			renderWindow((await connectedStore({ folders })).store, '{"folderId":"gone"}');
			await screen.findByRole('button', { name: /So What/ });

			expect(commands.libraryPage).toHaveBeenCalledExactlyOnceWith('all-media', '', 0, false);
		});

		it('creates, renames, moves and deletes folders in the host', async () => {
			commands.libraryCreateFolder.mockResolvedValue('new');
			commands.libraryRenameFolder.mockResolvedValue('pop');
			commands.libraryMoveFolder.mockResolvedValue('pop');
			renderWindow((await connectedStore({ folders })).store);
			const folderMenu = async (name: string, item: string) => {
				await fireEvent.contextMenu(screen.getByRole('button', { name }));
				await fireEvent.click(screen.getByRole('menuitem', { name: item }));
			};

			await fireEvent.click(screen.getByRole('button', { name: 'New folder' }));
			await fireEvent.input(screen.getByRole('textbox', { name: 'Name' }), {
				target: { value: 'Ads' }
			});
			await fireEvent.click(screen.getByRole('button', { name: 'Create' }));
			await folderMenu('Pop', 'Rename');
			await fireEvent.input(screen.getByRole('textbox', { name: 'Name' }), {
				target: { value: 'Rock' }
			});
			await fireEvent.click(screen.getByRole('button', { name: 'Rename' }));
			await folderMenu('Pop', 'Move to');
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Show' }));
			await folderMenu('Pop', 'Delete');
			await fireEvent.click(
				within(screen.getByRole('dialog')).getByRole('button', { name: 'Delete' })
			);

			expect(commands.libraryCreateFolder).toHaveBeenCalledExactlyOnceWith(null, 'Ads');
			expect(commands.libraryRenameFolder).toHaveBeenCalledExactlyOnceWith('pop', 'Rock', 'refuse');
			expect(commands.libraryMoveFolder).toHaveBeenCalledExactlyOnceWith(
				'pop',
				'show',
				null,
				'refuse'
			);
			expect(commands.libraryDeleteFolder).toHaveBeenCalledExactlyOnceWith('pop');
		});

		it('moves and adds songs to a folder, and removes them from it or from the library', async () => {
			renderWindow((await connectedStore({ folders })).store, '{"folderId":"pop"}');
			const songMenu = async (...items: string[]) => {
				await fireEvent.contextMenu(await screen.findByRole('button', { name: /So What/ }));
				for (const item of items) {
					await fireEvent.click(screen.getByRole('menuitem', { name: item }));
				}
			};

			await songMenu('Move to folder', 'Show');
			await songMenu('Add to folder', 'Pop');
			await songMenu('Remove from the library');
			await fireEvent.click(
				within(screen.getByRole('dialog')).getByRole('button', { name: 'Remove from the library' })
			);

			expect(commands.libraryMove).toHaveBeenCalledExactlyOnceWith('pop', [2], 'show', null);
			expect(commands.libraryAddTo).toHaveBeenCalledExactlyOnceWith('pop', [2], 'pop', null);
			await vi.waitFor(() =>
				expect(commands.libraryRemoveFromLibrary).toHaveBeenCalledExactlyOnceWith('pop', [2])
			);
		});

		it('stops asking before "Remove from this folder" in the setting all Library windows share', async () => {
			const saves = renderWindow((await connectedStore({ folders })).store, '{"folderId":"pop"}');
			await fireEvent.contextMenu(await screen.findByRole('button', { name: /So What/ }));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Remove from this folder' }));

			await fireEvent.click(screen.getByRole('checkbox', { name: "Don't ask again" }));
			await fireEvent.click(
				within(screen.getByRole('dialog')).getByRole('button', { name: 'Remove from this folder' })
			);

			expect(saves.saveSingletonSetting).toHaveBeenCalledExactlyOnceWith(
				'library.askBeforeRemovingFromFolder',
				false
			);
			expect(commands.libraryRemove).toHaveBeenCalledExactlyOnceWith('pop', [2]);
		});

		it('removes from a folder without asking while the setting is off', async () => {
			const { store } = await connectedStore(
				{ folders },
				{ 'library.askBeforeRemovingFromFolder': false }
			);
			renderWindow(store, '{"folderId":"pop"}');
			await fireEvent.contextMenu(await screen.findByRole('button', { name: /So What/ }));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Remove from this folder' }));

			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			expect(commands.libraryRemove).toHaveBeenCalledExactlyOnceWith('pop', [2]);
		});

		it('asks whether to keep the subfolders of an added folder, and adds as answered', async () => {
			commands.pickFolders.mockResolvedValue(['/music/Show']);
			commands.libraryCheckAdd.mockResolvedValue({
				folders: ['/music/Show'],
				hasSubfolders: true,
				clashes: []
			});
			renderWindow((await connectedStore({ folders })).store);

			await fireEvent.click(screen.getByRole('button', { name: 'Add a folder' }));
			await fireEvent.click(
				await screen.findByRole('checkbox', { name: 'Keep the subfolders as folders' })
			);
			await fireEvent.click(
				within(screen.getByRole('dialog')).getByRole('button', { name: 'Add' })
			);

			expect(commands.libraryCheckAdd).toHaveBeenCalledExactlyOnceWith('all-media', [
				'/music/Show'
			]);
			await vi.waitFor(() =>
				expect(commands.libraryAdd).toHaveBeenCalledExactlyOnceWith({
					paths: ['/music/Show'],
					folderId: 'all-media',
					beforeEntryId: null,
					keepSubfolders: true,
					asFolders: false,
					folderLine: null,
					choices: []
				})
			);
		});
	});
});
