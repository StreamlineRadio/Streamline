import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { LiveValue, StoreMessage } from '../lib/bindings';
import { HostStore } from '../lib/store.svelte';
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
		librarySort: vi.fn(),
		libraryUndoSort: vi.fn(),
		libraryRemove: vi.fn(),
		deckLoad: vi.fn()
	},
	subscriptions: [] as {
		onMessage: { onmessage: (payload: unknown) => void };
		onLive: { onmessage: (payload: unknown) => void };
	}[]
}));

vi.mock('../lib/bindings', () => ({ commands }));
vi.mock('@tauri-apps/api/core', () => ({
	Channel: class {
		onmessage: (payload: unknown) => void = () => {};
	}
}));

const LIBRARY = 'streamline:library@1';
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

async function connectedStore(libraryState: Record<string, unknown> = {}) {
	const store = new HostStore();
	await store.connect();
	const { onMessage, onLive } = subscriptions.at(-1)!;
	seq = 0;
	const send = (...messages: Record<string, unknown>[]) =>
		onMessage.onmessage(
			messages.map((message) => ({ epoch: 1, seq: ++seq, ...message }) as StoreMessage)
		);
	send({
		kind: 'snapshot',
		entries: [
			{
				instance: 'library',
				interface: LIBRARY,
				state: { folders: [], revision: 0, imports: [], ...libraryState }
			},
			{ instance: 'host', interface: FILE_DROP, state: { over: null } }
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
		live: (values: LiveValue[]) => onLive.onmessage(values)
	};
}

describe('LibraryWindow', () => {
	beforeEach(() => {
		subscriptions.length = 0;
		for (const command of Object.values(commands)) {
			command.mockReset();
			command.mockResolvedValue(null);
		}
		commands.libraryAdd.mockResolvedValue({ skipped: [] });
		commands.storeSubscribe.mockImplementation(async (onMessage, onLive) => {
			subscriptions.push({ onMessage, onLive });
		});
		commands.libraryPage.mockImplementation(async (_folderId: string, _text: string, offset: number) => ({
			items: [entry(offset), entry(offset + 1, { title: 'So What', artist: 'Miles Davis' })],
			total: 2
		}));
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
	});

	afterEach(() => {
		vi.restoreAllMocks();
	});

	it('lists the items of the library the host pages through', async () => {
		render(LibraryWindow, { store: (await connectedStore()).store });

		expect(await screen.findByRole('button', { name: /So What/ })).toHaveTextContent('Miles Davis');

		expect(commands.libraryPage).toHaveBeenCalledExactlyOnceWith('all-media', '', 0);
	});

	it('lists again when the host says the library changed, and not for every store message', async () => {
		const { store, send, libraryPatch } = await connectedStore();
		render(LibraryWindow, { store });
		await screen.findByRole('button', { name: /So What/ });

		send(libraryPatch({ imports: [importing()] }));
		await tick();
		expect(commands.libraryPage).toHaveBeenCalledTimes(1);

		send(libraryPatch({ revision: 1 }));
		await tick();
		await vi.waitFor(() => expect(commands.libraryPage).toHaveBeenCalledTimes(2));
	});

	it('loads a double-clicked item into the deck', async () => {
		render(LibraryWindow, { store: (await connectedStore()).store });

		await fireEvent.dblClick(await screen.findByRole('button', { name: /So What/ }));

		expect(commands.deckLoad).toHaveBeenCalledExactlyOnceWith('song-1');
	});

	it('says in the library that a playing deck does not load the item', async () => {
		commands.deckLoad.mockRejectedValue({ kind: 'playing' });
		render(LibraryWindow, { store: (await connectedStore()).store });

		await fireEvent.dblClick(await screen.findByRole('button', { name: /So What/ }));

		expect(await screen.findByRole('status')).toHaveTextContent(/The deck is playing/);
	});

	it('adds the files the user picks at the bottom, and asks the picker for songs only', async () => {
		commands.pickFiles.mockResolvedValue(['/music/a.mp3']);
		render(LibraryWindow, { store: (await connectedStore()).store });

		await fireEvent.click(screen.getByRole('button', { name: 'Add files' }));

		await vi.waitFor(() =>
			expect(commands.libraryAdd).toHaveBeenCalledExactlyOnceWith({
				paths: ['/music/a.mp3'],
				folderId: 'all-media',
				beforeEntryId: null,
				keepSubfolders: false,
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
		render(LibraryWindow, { store: (await connectedStore()).store });

		await fireEvent.click(screen.getByRole('button', { name: 'Add a folder' }));

		expect(await screen.findByText(/\/music\/b can't be read\./)).toBeInTheDocument();
	});

	it('adds the folders the user picks at the bottom', async () => {
		commands.pickFolders.mockResolvedValue(['/music/a', '/music/b']);
		render(LibraryWindow, { store: (await connectedStore()).store });

		await fireEvent.click(screen.getByRole('button', { name: 'Add a folder' }));

		await vi.waitFor(() =>
			expect(commands.libraryAdd).toHaveBeenCalledExactlyOnceWith({
				paths: ['/music/a', '/music/b'],
				folderId: 'all-media',
				beforeEntryId: null,
				keepSubfolders: false,
				choices: []
			})
		);
		expect(commands.pickFolders).toHaveBeenCalledExactlyOnceWith(true);
	});

	it('shows how far an add is that the host publishes, and stops it', async () => {
		const { store } = await connectedStore({ imports: [importing({ id: 5 })] });
		render(LibraryWindow, { store });

		expect(await screen.findByText('Adding 10 of 100')).toBeInTheDocument();
		await fireEvent.click(screen.getByRole('button', { name: 'Stop' }));

		expect(commands.libraryStopImport).toHaveBeenCalledExactlyOnceWith(5);
	});

	it('says how many songs of an add were there already, also when the whole add came in one batch of messages', async () => {
		const { store, send, libraryPatch } = await connectedStore();
		render(LibraryWindow, { store });
		await screen.findByRole('button', { name: /So What/ });

		send(
			libraryPatch({ imports: [importing({ state: 'waiting', total: null, done: 0 })] }),
			libraryPatch({ imports: [importing({ total: 3, done: 3, alreadyThere: 2 })] }),
			libraryPatch({ imports: [] })
		);

		await vi.waitFor(() =>
			expect(screen.getByRole('status')).toHaveTextContent(
				'2 of the 3 songs were already in the list. They stay where they are.'
			)
		);
	});

	it('names the folders of an add that could not be read, also when the whole add came in one batch of messages', async () => {
		const { store, send, libraryPatch } = await connectedStore();
		render(LibraryWindow, { store });
		await screen.findByRole('button', { name: /So What/ });

		send(
			libraryPatch({ imports: [importing({ total: 3, done: 3, unreadable: ['/music/locked'] })] }),
			libraryPatch({ imports: [] })
		);

		await vi.waitFor(() =>
			expect(screen.getByRole('status')).toHaveTextContent("/music/locked can't be read.")
		);
	});

	it('adds dropped files at the line above the item they are dropped on', async () => {
		const { store, send } = await connectedStore();
		render(LibraryWindow, { store });
		await screen.findByRole('button', { name: /So What/ });

		send({
			kind: 'event',
			instance: 'host',
			interface: FILE_DROP,
			event: 'dropped',
			payload: { paths: ['/music/a.mp3'], x: 20, y: LIST_TOP + ROW_HEIGHT + 3, shift: false }
		});

		expect(commands.libraryAdd).toHaveBeenCalledExactlyOnceWith({
				paths: ['/music/a.mp3'],
				folderId: 'all-media',
				beforeEntryId: 2,
				keepSubfolders: false,
				choices: []
			});
	});

	it('shows the line where the host says the files are dragged', async () => {
		const { store, live } = await connectedStore();
		render(LibraryWindow, { store });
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

	it('ignores a drop that is not what the host sends', async () => {
		const { store, send } = await connectedStore();
		render(LibraryWindow, { store });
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
		render(LibraryWindow, { store });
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

	it('shows no "Undo" for the sort of another list', async () => {
		const { store } = await connectedStore({ undoSortFolderId: 'pop' });
		render(LibraryWindow, { store });
		await screen.findByRole('button', { name: /So What/ });

		expect(screen.queryByRole('button', { name: 'Undo' })).not.toBeInTheDocument();
	});

	it('sorts the list the way the menu says', async () => {
		render(LibraryWindow, { store: (await connectedStore()).store });
		await screen.findByRole('button', { name: /So What/ });

		await fireEvent.click(screen.getByRole('button', { name: 'Menu' }));
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Sort all' }));
		await fireEvent.click(screen.getByRole('menuitem', { name: 'File name' }));
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Descending' }));

		expect(commands.librarySort).toHaveBeenCalledExactlyOnceWith('all-media', 'fileName', 'descending');
	});

	it('removes the selected entries from the library after asking', async () => {
		render(LibraryWindow, { store: (await connectedStore()).store });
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

		await vi.waitFor(() => expect(commands.libraryRemove).toHaveBeenCalledExactlyOnceWith('all-media', [1, 2]));
	});
});
