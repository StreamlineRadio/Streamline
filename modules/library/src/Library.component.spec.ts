import type { ModuleToast, ShowToast } from '@streamline/components';
import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { FolderNode } from './folder-tree';
import type { FolderChange } from './library-state';
import Library from './Library.svelte';
import type {
	DeleteOutcome,
	DragOver,
	Dropped,
	ImportProgress,
	ItemPage,
	LibraryHost,
	LibraryItem,
	Position,
	SkippedPath
} from './types';

const { interactable, interact } = vi.hoisted(() => {
	const interactable = { styleCursor: vi.fn(), draggable: vi.fn(), unset: vi.fn() };
	interactable.styleCursor.mockReturnValue(interactable);
	interactable.draggable.mockReturnValue(interactable);
	return { interactable, interact: vi.fn(() => interactable) };
});

vi.mock('interactjs', () => ({ default: interact }));

const ROW_HEIGHT = 44;
const COMPACT_ROW_HEIGHT = 24;
const LIST_HEIGHT = 440;
const LIST_TOP = 100;
const LIST_LEFT = 10;
const LIST_WIDTH = 300;

const item = (index: number, extra: Partial<LibraryItem> = {}): LibraryItem => ({
	entryId: index + 1,
	songId: `song-${index}`,
	title: `Song ${index}`,
	path: `/music/${index}.mp3`,
	missing: false,
	...extra
});

const help = item(0, {
	title: 'Help!',
	artist: 'The Beatles',
	album: 'Help!',
	durationSec: 141
});
const soWhat = item(1, { title: 'So What', artist: 'Miles Davis' });

/** The page of a list of `total` items that starts at `offset`, with `first` as its first items. */
const pageAt = (offset: number, total: number, first: LibraryItem[] = []): ItemPage => ({
	items: Array.from({ length: Math.max(0, Math.min(200, total - offset)) }, (_, index) =>
		offset + index < first.length ? first[offset + index] : item(offset + index)
	),
	total
});

const importing = (extra: Partial<ImportProgress> = {}): ImportProgress => ({
	id: 1,
	state: 'adding',
	total: 3_000,
	done: 1_200,
	alreadyThere: 0,
	unreadable: [],
	...extra
});

type RenderOptions = {
	total?: number;
	first?: LibraryItem[];
	imports?: ImportProgress[];
	canUndoSort?: boolean;
	undoableFolders?: FolderChange | null;
	folders?: FolderNode[];
	askBeforeRemoving?: boolean;
	startFolderId?: string;
	dragOver?: DragOver | null;
	compact?: boolean;
} & Partial<LibraryHost>;

function renderLibrary({
	total = 2,
	first = [help, soWhat],
	imports = [],
	canUndoSort = false,
	undoableFolders = null,
	folders = [],
	askBeforeRemoving = true,
	startFolderId = 'all-media',
	dragOver = null,
	compact = false,
	...overrides
}: RenderOptions = {}) {
	let importsListener: (imports: ImportProgress[]) => void = () => {};
	let dropListener: (dropped: Dropped) => void = () => {};
	const host = {
		pickFiles: vi.fn<LibraryHost['pickFiles']>(async () => []),
		pickFolders: vi.fn<LibraryHost['pickFolders']>(async () => []),
		checkAdd: vi.fn<LibraryHost['checkAdd']>(async () => ({
			folders: [],
			hasSubfolders: false,
			files: [],
			skipped: [],
			clashes: []
		})),
		page: vi.fn<LibraryHost['page']>(async (_folderId, _text, offset) =>
			pageAt(offset, total, first)
		),
		add: vi.fn<LibraryHost['add']>(async () => []),
		stopImport: vi.fn<LibraryHost['stopImport']>(async () => null),
		loadSong: vi.fn<LibraryHost['loadSong']>(async () => null),
		dragSongs: vi.fn<LibraryHost['dragSongs']>(() => ({
			move: () => {},
			drop: async () => {},
			cancel: () => {}
		})),
		checkFiles: vi.fn<LibraryHost['checkFiles']>(async () => null),
		pickFile: vi.fn<LibraryHost['pickFile']>(async () => []),
		locate: vi.fn<LibraryHost['locate']>(async () => 1),
		deleteFromDevice: vi.fn<LibraryHost['deleteFromDevice']>(async (): Promise<DeleteOutcome> => ({
			deleted: 1,
			failed: [],
			removalFailed: false
		})),
		entryIds: vi.fn<LibraryHost['entryIds']>(async (_folderId, _text, offset, count) =>
			Array.from({ length: Math.max(0, Math.min(count, total - offset)) }, (_, i) => offset + i + 1)
		),
		move: vi.fn<LibraryHost['move']>(async () => null),
		sort: vi.fn<LibraryHost['sort']>(async () => null),
		shuffle: vi.fn<LibraryHost['shuffle']>(async () => null),
		copy: vi.fn<LibraryHost['copy']>(async () => null),
		undoSort: vi.fn<LibraryHost['undoSort']>(async () => null),
		remove: vi.fn<LibraryHost['remove']>(async () => null),
		moveTo: vi.fn<LibraryHost['moveTo']>(async () => null),
		addTo: vi.fn<LibraryHost['addTo']>(async () => null),
		removeFromLibrary: vi.fn<LibraryHost['removeFromLibrary']>(async () => null),
		createFolder: vi.fn<LibraryHost['createFolder']>(async () => 'new-folder'),
		renameFolder: vi.fn<LibraryHost['renameFolder']>(async (folderId) => folderId),
		moveFolder: vi.fn<LibraryHost['moveFolder']>(async (folderId) => folderId),
		sortFolders: vi.fn<LibraryHost['sortFolders']>(async () => null),
		undoFolders: vi.fn<LibraryHost['undoFolders']>(async () => null),
		deleteFolder: vi.fn<LibraryHost['deleteFolder']>(async () => null),
		saveOpenFolder: vi.fn<LibraryHost['saveOpenFolder']>(),
		stopAskingBeforeRemoving: vi.fn<LibraryHost['stopAskingBeforeRemoving']>(async () => null),
		onImports: vi.fn<LibraryHost['onImports']>((listener) => {
			importsListener = listener;
			return () => {};
		}),
		onDrop: vi.fn<LibraryHost['onDrop']>((listener) => {
			dropListener = listener;
			return () => {};
		}),
		...overrides
	};
	const rendered = render(Library, {
		showToast,
		revision: 1,
		imports,
		undoSortFolderId: canUndoSort ? startFolderId : null,
		undoFolders: undoableFolders,
		folders,
		askBeforeRemoving,
		startFolderId,
		dragOver,
		compact,
		host
	});
	return {
		...rendered,
		host,
		importsChange: (next: ImportProgress[]) => importsListener(next),
		dropFiles: (dropped: Dropped) => dropListener(dropped)
	};
}

const button = (name: string) => screen.getByRole('button', { name });
const row = (title: RegExp) => screen.findByRole('button', { name: title });
const list = () => document.querySelector<HTMLElement>('[data-library-list]')!;
const songList = () => screen.getByRole('list', { name: 'Songs' });
/** The pointer drag the song list asked interact.js for. */
const songDrag = () =>
	[...interactable.draggable.mock.calls]
		.reverse()
		.find(([options]: { allowFrom: string }[]) => options.allowFrom === '[data-song-row]')![0];
const dropLine = () => document.querySelector('[data-drop-line]');

/** The toasts the library showed in its window, each with whether it was closed since. */
let shownToasts: (ModuleToast & { closed: boolean })[] = [];
const showToast = vi.fn<ShowToast>((toast) => {
	const shown = { ...toast, closed: false };
	shownToasts.push(shown);
	return () => {
		shown.closed = true;
	};
});
const openToasts = () => shownToasts.filter((toast) => !toast.closed);
/** A toast of this kind whose text holds `text`. */
const toastWith = (kind: ModuleToast['kind'], text: string) =>
	expect.objectContaining({ kind, text: expect.stringContaining(text) });
/** What the library says in its window now, one line for each toast that is open. */
const messages = () => {
	const box = document.createElement('div');
	for (const toast of openToasts()) {
		const line = document.createElement('p');
		line.dataset.kind = toast.kind;
		line.textContent = toast.text;
		box.append(line);
	}
	return box;
};

async function scrollTo(scrollTop: number) {
	list().scrollTop = scrollTop;
	await fireEvent.scroll(list());
}

const pause = (ms = 0) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/** The library says its songs changed: the pages in view are asked for again, and the pages out of view are dropped. */
async function refreshList(view: ReturnType<typeof renderLibrary>, revision: number) {
	const page = vi.mocked(view.host.page);
	const asked = page.mock.calls.length;
	await view.rerender({ revision });
	await vi.waitFor(() => expect(page.mock.calls.length).toBeGreaterThan(asked));
	await pause();
}

/** Where the cursor is when it is over `line` of the list, as a drag reports it. */
const atLine = (line: number, scrolled = 0): Position => ({
	x: LIST_LEFT + 20,
	y: LIST_TOP + line * ROW_HEIGHT - scrolled
});

/** The top of the line under a cursor `y` pixels below the top of the list, as it is scrolled now. */
const lineUnder = (y: number) => Math.round((y + list().scrollTop) / ROW_HEIGHT) * ROW_HEIGHT;

/** A library of 10 songs whose host moves the songs at once but answers late, while the rows on the page stay as they were. */
function renderWithSlowMoves(options: RenderOptions = {}) {
	const list = Array.from({ length: 10 }, (_, index) => index + 1);
	const answers: { finish: () => void; fail: (error: unknown) => void }[] = [];
	const move = vi.fn<LibraryHost['move']>((_folderId, entryIds, line) => {
		const moved = new Set(entryIds);
		const above = list.slice(0, line).filter((entryId) => !moved.has(entryId));
		const below = list.slice(line).filter((entryId) => !moved.has(entryId));
		list.splice(0, list.length, ...above, ...entryIds, ...below);
		return new Promise<null>((resolve, reject) =>
			answers.push({ finish: () => resolve(null), fail: reject })
		);
	});
	const entryIds = vi.fn<LibraryHost['entryIds']>(async (_folderId, _text, offset, count) =>
		list.slice(offset, offset + count)
	);
	const view = renderLibrary({ total: 10, first: [], move, entryIds, ...options });
	const answerMove = async (turn: number, outcome: 'finish' | 'fail') => {
		await vi.waitFor(() => expect(answers.length).toBeGreaterThanOrEqual(turn));
		if (outcome === 'finish') answers[turn - 1].finish();
		else answers[turn - 1].fail({ kind: 'listChanged' });
		await pause();
	};
	return {
		...view,
		move,
		entryIds,
		list,
		finishMove: (turn: number) => answerMove(turn, 'finish'),
		failMove: (turn: number) => answerMove(turn, 'fail')
	};
}

beforeEach(() => {
	const rect = (top: number, height: number, left: number, width: number) =>
		({
			top,
			bottom: top + height,
			left,
			right: left + width,
			height,
			width,
			x: left,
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
		return this.hasAttribute('data-library-list')
			? rect(LIST_TOP, LIST_HEIGHT, LIST_LEFT, LIST_WIDTH)
			: rect(0, 0, 0, 0);
	});
	document.elementFromPoint = vi.fn(() => list());
	// The library looks through its toasts with this, and jsdom has neither of the two.
	document.elementsFromPoint = (x, y) => {
		const under = document.elementFromPoint(x, y);
		return under ? [under] : [];
	};
	shownToasts = [];
	showToast.mockClear();
});

afterEach(() => {
	vi.restoreAllMocks();
});

describe('Library', () => {
	describe('the list', () => {
		it('lists the items from the top, with artist, album, length and path', async () => {
			const { host } = renderLibrary();

			const helpRow = await row(/Help!/);

			expect(host.page).toHaveBeenCalledExactlyOnceWith('all-media', '', 0);
			expect(helpRow).toHaveTextContent('The Beatles · Help!');
			expect(helpRow).toHaveTextContent('2:21');
			expect(helpRow).toHaveAttribute('title', '/music/0.mp3');
			expect(await row(/So What/)).toHaveTextContent('Miles Davis');
			expect(screen.getByText('2 songs')).toBeInTheDocument();
		});

		it('says one song in the singular', async () => {
			renderLibrary({ total: 1, first: [help] });

			expect(await screen.findByText('1 song')).toBeInTheDocument();
		});

		it('only draws the rows in view and a few around them, also with 100,000 items', async () => {
			renderLibrary({ total: 100_000, first: [] });
			await screen.findByText('Song 0');

			expect(within(songList()).getAllByRole('listitem').length).toBeLessThanOrEqual(
				LIST_HEIGHT / ROW_HEIGHT + 12
			);
			expect(songList()).toHaveStyle({ height: `${100_000 * ROW_HEIGHT}px` });
			expect(screen.getByText('100,000 songs')).toBeInTheDocument();

			await scrollTo(60_000 * ROW_HEIGHT);

			expect(await screen.findByText('Song 60000')).toBeInTheDocument();
			expect(screen.queryByText('Song 0')).not.toBeInTheDocument();
			expect(within(songList()).getAllByRole('listitem').length).toBeLessThanOrEqual(
				LIST_HEIGHT / ROW_HEIGHT + 12
			);
		});

		it('asks for the page that holds the rows when the list scrolls there, and keeps its place', async () => {
			const { host } = renderLibrary({ total: 1_000, first: [] });
			await screen.findByText('Song 0');

			await scrollTo(450 * ROW_HEIGHT);

			expect(await screen.findByText('Song 450')).toBeInTheDocument();
			expect(vi.mocked(host.page).mock.calls.map(([, , offset]) => offset)).toEqual([0, 400]);
			const placed = screen.getByText('Song 450').closest('li')!;
			expect(placed).toHaveStyle({ top: `${450 * ROW_HEIGHT}px` });
			expect(placed).toHaveAttribute('aria-posinset', '451');
			expect(placed).toHaveAttribute('aria-setsize', '1000');
		});

		it('shows an empty row until the page of the row is there', async () => {
			let answer: (page: ItemPage) => void = () => {};
			const { host } = renderLibrary({
				total: 1_000,
				first: [],
				page: vi.fn<LibraryHost['page']>((_folderId, _text, offset) =>
					offset === 0
						? Promise.resolve(pageAt(0, 1_000))
						: new Promise((resolve) => (answer = resolve))
				)
			});
			await screen.findByText('Song 0');

			await scrollTo(450 * ROW_HEIGHT);

			await vi.waitFor(() => expect(host.page).toHaveBeenCalledTimes(2));
			const rows = within(songList()).getAllByRole('listitem');
			expect(rows.length).toBeGreaterThan(5);
			expect(within(rows[5]).queryByRole('button')).not.toBeInTheDocument();
			answer(pageAt(400, 1_000));
			expect(await screen.findByText('Song 450')).toBeInTheDocument();
		});

		it('greys an item out when its file is missing, and says why', async () => {
			renderLibrary({ first: [item(0, { title: 'Gone', missing: true }), soWhat] });

			const gone = await row(/Gone/);

			expect(
				within(gone).getByRole('img', { name: "This file can't be found or read." })
			).toBeInTheDocument();
			expect(gone).toHaveAttribute(
				'title',
				expect.stringContaining("This file can't be found or read.")
			);
			expect(gone).toHaveAttribute('title', expect.stringContaining('/music/0.mp3'));
			expect(gone.querySelector('.opacity-50')).not.toBeNull();
			expect(within(await row(/So What/)).queryByRole('img')).not.toBeInTheDocument();
		});

		it('lists again when the songs of the library changed, and not on every render', async () => {
			const { host, rerender } = renderLibrary();
			await row(/Help!/);

			await rerender({ imports: [importing()] });
			expect(host.page).toHaveBeenCalledTimes(1);

			await rerender({ revision: 2 });
			await vi.waitFor(() => expect(host.page).toHaveBeenCalledTimes(2));
			expect(await row(/Help!/)).toBeInTheDocument();
		});

		it('says when the songs did not load, and keeps what it has', async () => {
			vi.spyOn(console, 'warn').mockImplementation(() => {});
			const page = vi
				.fn<LibraryHost['page']>()
				.mockResolvedValueOnce(pageAt(0, 1_000, [help]))
				.mockRejectedValue({ kind: 'db', message: 'disk error' });
			renderLibrary({ page });
			await row(/Help!/);

			await scrollTo(300 * ROW_HEIGHT);

			await vi.waitFor(() => expect(messages()).toHaveTextContent("The songs didn't load."));
			await scrollTo(0);
			expect(await row(/Help!/)).toBeInTheDocument();
		});
	});

	describe('search', () => {
		it('lists the items that match while the user types, from the top', async () => {
			const page = vi.fn<LibraryHost['page']>(async (_folderId, text, offset) =>
				text === 'miles' ? pageAt(offset, 1, [soWhat]) : pageAt(offset, 1_000, [help, soWhat])
			);
			renderLibrary({ page });
			await row(/Help!/);
			await scrollTo(50 * ROW_HEIGHT);

			await fireEvent.input(screen.getByRole('searchbox', { name: 'Search songs' }), {
				target: { value: 'miles' }
			});

			await vi.waitFor(() =>
				expect(screen.queryByRole('button', { name: /Help!/ })).not.toBeInTheDocument()
			);
			expect(page).toHaveBeenLastCalledWith('all-media', 'miles', 0);
			expect(list().scrollTop).toBe(0);
			expect(screen.getByText('1 song')).toBeInTheDocument();
			expect(await row(/So What/)).toBeInTheDocument();
		});

		it('asks one search at a time, and only for the text it ends with', async () => {
			const answers: (() => void)[] = [];
			const page = vi.fn<LibraryHost['page']>((_folderId, text, offset) =>
				text === ''
					? Promise.resolve(pageAt(offset, 2, [help, soWhat]))
					: new Promise((resolve) => answers.push(() => resolve(pageAt(offset, 1, [soWhat]))))
			);
			renderLibrary({ page });
			await row(/Help!/);
			const searchbox = screen.getByRole('searchbox');

			await fireEvent.input(searchbox, { target: { value: 'mi' } });
			await fireEvent.input(searchbox, { target: { value: 'mil' } });
			await fireEvent.input(searchbox, { target: { value: 'miles' } });

			expect(page).toHaveBeenCalledTimes(2);
			answers[0]();
			await vi.waitFor(() => expect(page).toHaveBeenCalledTimes(3));
			expect(page).toHaveBeenLastCalledWith('all-media', 'miles', 0);
		});

		it('says that nothing matches', async () => {
			const page = vi.fn<LibraryHost['page']>(async (_folderId, text, offset) =>
				text === '' ? pageAt(offset, 2, [help, soWhat]) : pageAt(offset, 0)
			);
			renderLibrary({ page });
			await row(/Help!/);

			await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'nope' } });

			expect(await screen.findByText('No songs match this search.')).toBeInTheDocument();
		});
	});

	describe('an empty library', () => {
		it('says there are no songs, and how to add some', async () => {
			renderLibrary({ total: 0, first: [] });

			expect(await screen.findByText('No songs yet')).toBeInTheDocument();
			expect(
				screen.getByText('Add files or a folder with music to fill the library, or drop them here.')
			).toBeInTheDocument();
		});

		it('says that the songs show up as they are added while an add runs', async () => {
			renderLibrary({ total: 0, first: [], imports: [importing({ done: 0 })] });

			expect(
				await screen.findByText('The songs show up here as they are added.')
			).toBeInTheDocument();
		});
	});

	describe('adding by button', () => {
		it('adds the files the user picks at the bottom', async () => {
			const { host } = renderLibrary({
				pickFiles: vi.fn<LibraryHost['pickFiles']>(async () => ['/music/a.mp3', '/music/b.mp3'])
			});

			await fireEvent.click(button('Add files'));

			await vi.waitFor(() =>
				expect(host.add).toHaveBeenCalledExactlyOnceWith({
					paths: ['/music/a.mp3', '/music/b.mp3'],
					folderId: 'all-media',
					beforeEntryId: null,
					keepSubfolders: false,
					asFolders: false,
					folderLine: null,
					choices: []
				})
			);
			expect(host.pickFolders).not.toHaveBeenCalled();
		});

		it('adds the folders the user picks together, at the bottom', async () => {
			const { host } = renderLibrary({
				pickFolders: vi.fn<LibraryHost['pickFolders']>(async () => ['/music/a', '/music/b'])
			});

			await fireEvent.click(button('Add a folder'));

			await vi.waitFor(() =>
				expect(host.add).toHaveBeenCalledExactlyOnceWith({
					paths: ['/music/a', '/music/b'],
					folderId: 'all-media',
					beforeEntryId: null,
					keepSubfolders: false,
					asFolders: false,
					folderLine: null,
					choices: []
				})
			);
		});

		it('opens one picker at a time, and adds nothing when the user cancels', async () => {
			let closePicker: (paths: string[]) => void = () => {};
			const { host } = renderLibrary({
				pickFolders: vi.fn<LibraryHost['pickFolders']>(
					() => new Promise((resolve) => (closePicker = resolve))
				)
			});

			await fireEvent.click(button('Add a folder'));
			expect(button('Add a folder')).toBeDisabled();
			expect(button('Add files')).toBeDisabled();

			closePicker([]);
			await vi.waitFor(() => expect(button('Add a folder')).toBeEnabled());
			expect(host.add).not.toHaveBeenCalled();
		});

		it('says when the picker does not open', async () => {
			vi.spyOn(console, 'warn').mockImplementation(() => {});
			renderLibrary({
				pickFiles: vi.fn<LibraryHost['pickFiles']>().mockRejectedValue('no portal')
			});

			await fireEvent.click(button('Add files'));

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([toastWith('error', "The file picker didn't open.")])
			);
			expect(button('Add files')).toBeEnabled();
		});

		it.each([
			[
				{ kind: 'pathsRefused', paths: [{ path: '/music/a', reason: 'notFound' }] },
				'error',
				'There is nothing at /music/a.'
			],
			[
				{ kind: 'pathsRefused', paths: [{ path: '/music/a', reason: 'notHandedOver' }] },
				'warning',
				"/music/a wasn't picked or dropped, so it isn't added."
			],
			[
				{ kind: 'pathsRefused', paths: [{ path: '/music/a', reason: 'notAudio' }] },
				'warning',
				"/music/a isn't an audio file."
			],
			[
				{ kind: 'pathsRefused', paths: [{ path: '/music/a', reason: 'unreadable' }] },
				'error',
				"/music/a can't be read."
			],
			[
				{ kind: 'pathsRefused', paths: [{ path: 'D:\\a', reason: 'networkPath' }] },
				'warning',
				'D:\\a is on the network.'
			],
			[{ kind: 'busy' }, 'warning', 'Try again in a moment.'],
			[{ kind: 'db', message: 'disk error' }, 'error', "Couldn't add what you picked."]
		])(
			'says why nothing was added, as a toast of its own kind: %j',
			async (refusal, kind, text) => {
				renderLibrary({
					pickFolders: vi.fn<LibraryHost['pickFolders']>(async () => ['/music/a']),
					add: vi.fn<LibraryHost['add']>().mockRejectedValue(refusal)
				});

				await fireEvent.click(button('Add a folder'));

				await vi.waitFor(() =>
					expect(openToasts()).toEqual([toastWith(kind as ModuleToast['kind'], text)])
				);
			}
		);

		it('names each path that was left out when the rest was added, and says why', async () => {
			const add = vi.fn<LibraryHost['add']>().mockResolvedValue([
				{ path: '/music/a', reason: 'unreadable' },
				{ path: '/music/c', reason: 'notFound' }
			]);
			renderLibrary({
				pickFolders: vi.fn<LibraryHost['pickFolders']>(async () => [
					'/music/a',
					'/music/b',
					'/music/c'
				]),
				add
			});

			await fireEvent.click(button('Add a folder'));

			await vi.waitFor(() => expect(messages()).toHaveTextContent("/music/a can't be read."));
			expect(add).toHaveBeenCalledExactlyOnceWith({
				paths: ['/music/a', '/music/b', '/music/c'],
				folderId: 'all-media',
				beforeEntryId: null,
				keepSubfolders: false,
				asFolders: false,
				folderLine: null,
				choices: []
			});
			expect(messages()).toHaveTextContent('There is nothing at /music/c.');
			expect(messages()).not.toHaveTextContent('/music/b');
			expect(messages().querySelectorAll('[data-kind="error"]')).toHaveLength(2);
		});

		it('says nothing when every path was added', async () => {
			renderLibrary({ pickFolders: vi.fn<LibraryHost['pickFolders']>(async () => ['/music/a']) });

			await fireEvent.click(button('Add a folder'));

			await vi.waitFor(() =>
				expect(screen.getByRole('button', { name: 'Add a folder' })).toBeEnabled()
			);
			expect(messages()).toHaveTextContent(/^\s*$/);
		});

		it('says why for every path that was refused, each as its own toast, and leaves them when the user adds again', async () => {
			const add = vi.fn<LibraryHost['add']>().mockRejectedValueOnce({
				kind: 'pathsRefused',
				paths: [
					{ path: '/a', reason: 'unreadable' },
					{ path: '/c', reason: 'notFound' }
				]
			});
			renderLibrary({
				pickFolders: vi.fn<LibraryHost['pickFolders']>(async () => ['/a', '/b', '/c']),
				add
			});

			await fireEvent.click(button('Add a folder'));

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([
					toastWith('error', "/a can't be read."),
					toastWith('error', 'There is nothing at /c.')
				])
			);

			add.mockRejectedValueOnce({ kind: 'busy' });
			await fireEvent.click(button('Add a folder'));
			await vi.waitFor(() => expect(messages()).toHaveTextContent('Try again in a moment.'));
			add.mockResolvedValueOnce([]);
			await fireEvent.click(button('Add a folder'));
			await pause();

			expect(openToasts()).toEqual([
				toastWith('error', "/a can't be read."),
				toastWith('error', 'There is nothing at /c.'),
				toastWith('warning', 'Try again in a moment.')
			]);
		});
	});

	describe('an add that refuses many paths', () => {
		const refused = (count: number, reason: string) =>
			Array.from({ length: count }, (_, i) => ({ path: `/music/${i + 1}.mp3`, reason }));

		it('says 300 refused paths as one toast, with the first 3 and the number of the rest', async () => {
			renderLibrary({
				pickFolders: vi.fn<LibraryHost['pickFolders']>(async () => ['/music']),
				add: vi
					.fn<LibraryHost['add']>()
					.mockRejectedValue({ kind: 'pathsRefused', paths: refused(300, 'unreadable') })
			});

			await fireEvent.click(button('Add a folder'));

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([
					toastWith(
						'error',
						"300 paths can't be read. Check that you are allowed to open them: /music/1.mp3, /music/2.mp3, /music/3.mp3 and 297 more."
					)
				])
			);
		});

		it('says the paths that an add leaves out, while it adds the others, as one toast for each reason', async () => {
			renderLibrary({
				pickFiles: vi.fn<LibraryHost['pickFiles']>(async () => ['/music']),
				add: vi
					.fn<LibraryHost['add']>()
					.mockResolvedValue([...refused(4, 'notAudio'), ...refused(2, 'notFound')])
			});

			await fireEvent.click(button('Add files'));

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([
					toastWith(
						'warning',
						"4 paths aren't audio files: /music/1.mp3, /music/2.mp3, /music/3.mp3 and 1 more."
					),
					toastWith('error', 'There is nothing at 2 paths: /music/1.mp3 and /music/2.mp3.')
				])
			);
		});
	});

	describe('adding by dropping files', () => {
		it('shows the line between two rows, in the upper or lower half of the row under the cursor', async () => {
			renderLibrary({ total: 10, first: [], dragOver: atLine(3) });
			await screen.findByText('Song 0');

			expect(dropLine()).toHaveStyle({ top: `${3 * ROW_HEIGHT}px` });
		});

		it('moves the line with the cursor, also when the list is scrolled', async () => {
			const view = renderLibrary({ total: 1_000, first: [], dragOver: atLine(3) });
			await screen.findByText('Song 0');
			await scrollTo(100 * ROW_HEIGHT);
			await screen.findByText('Song 100');

			await view.rerender({ dragOver: atLine(103, 100 * ROW_HEIGHT) });
			expect(dropLine()).toHaveStyle({ top: `${103 * ROW_HEIGHT}px` });
		});

		it('shows the line at the bottom below the last row', async () => {
			renderLibrary({ total: 3, first: [], dragOver: atLine(8) });
			await screen.findByText('Song 0');

			expect(dropLine()).toHaveStyle({ top: `${3 * ROW_HEIGHT}px` });
		});

		it('shows the line at the top of an empty list', async () => {
			renderLibrary({ total: 0, first: [], dragOver: atLine(2) });
			await screen.findByText('No songs yet');

			expect(dropLine()).toHaveStyle({ top: '0px' });
		});

		it('has no line while there is search text, and outlines the list instead', async () => {
			const view = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');
			await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'song' } });

			await view.rerender({ dragOver: atLine(3) });

			expect(dropLine()).toBeNull();
			expect(list()).toHaveClass('ring-2');
		});

		it('outlines the list when the files are over the rest of the window', async () => {
			const view = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');
			expect(list()).not.toHaveClass('ring-2');

			await view.rerender({ dragOver: { x: LIST_LEFT + 20, y: LIST_TOP - 30 } });

			expect(dropLine()).toBeNull();
			expect(list()).toHaveClass('ring-2');
		});

		it('shows nothing while the files are over another window', async () => {
			renderLibrary({ total: 10, first: [], dragOver: atLine(3) });
			await screen.findByText('Song 0');
			document.elementFromPoint = vi.fn(() => document.body);

			const view = renderLibrary({ total: 10, first: [], dragOver: atLine(4) });
			await vi.waitFor(() => expect(view.container.querySelector('[data-drop-line]')).toBeNull());
			expect(view.container.querySelector('[data-library-list]')).not.toHaveClass('ring-2');
		});

		it('adds the files at the line above the item under it', async () => {
			const { host, dropFiles } = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');

			dropFiles({ paths: ['/music/a.mp3', '/music/b.mp3'], ...atLine(3) });

			await vi.waitFor(() =>
				expect(host.add).toHaveBeenCalledExactlyOnceWith({
					paths: ['/music/a.mp3', '/music/b.mp3'],
					folderId: 'all-media',
					beforeEntryId: 4,
					keepSubfolders: false,
					asFolders: false,
					folderLine: null,
					choices: []
				})
			);
		});

		it('adds at the bottom when the files are dropped below the last row', async () => {
			const { host, dropFiles } = renderLibrary({ total: 3, first: [] });
			await screen.findByText('Song 0');

			dropFiles({ paths: ['/music/a.mp3'], ...atLine(8) });

			await vi.waitFor(() =>
				expect(host.add).toHaveBeenCalledExactlyOnceWith({
					paths: ['/music/a.mp3'],
					folderId: 'all-media',
					beforeEntryId: null,
					keepSubfolders: false,
					asFolders: false,
					folderLine: null,
					choices: []
				})
			);
		});

		it('adds at the bottom when the files are dropped elsewhere in the window, or while there is search text', async () => {
			const { host, dropFiles } = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');

			dropFiles({ paths: ['/music/a.mp3'], x: LIST_LEFT + 20, y: LIST_TOP - 30 });
			await vi.waitFor(() =>
				expect(host.add).toHaveBeenLastCalledWith({
					paths: ['/music/a.mp3'],
					folderId: 'all-media',
					beforeEntryId: null,
					keepSubfolders: false,
					asFolders: false,
					folderLine: null,
					choices: []
				})
			);

			await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'song' } });
			dropFiles({ paths: ['/music/b.mp3'], ...atLine(3) });
			await vi.waitFor(() =>
				expect(host.add).toHaveBeenLastCalledWith({
					paths: ['/music/b.mp3'],
					folderId: 'all-media',
					beforeEntryId: null,
					keepSubfolders: false,
					asFolders: false,
					folderLine: null,
					choices: []
				})
			);
		});

		it('adds nothing when the files are dropped on another window', async () => {
			const { host, dropFiles } = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');
			document.elementFromPoint = vi.fn(() => document.body);

			dropFiles({ paths: ['/music/a.mp3'], ...atLine(3) });

			expect(host.add).not.toHaveBeenCalled();
		});

		it('adds the files dropped on a toast over the window as if they were dropped on the window below it', async () => {
			const toastElement = document.body.appendChild(document.createElement('div'));
			toastElement.dataset.moduleToasts = '';
			const { host, dropFiles } = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');
			// The pointer is over the toast, which lies over the search row, and the list is under it.
			document.elementFromPoint = vi.fn(() => toastElement);
			document.elementsFromPoint = vi.fn(() => [toastElement, list()]);

			dropFiles({ paths: ['/music/a.mp3'], ...atLine(3) });

			await vi.waitFor(() => expect(host.add).toHaveBeenCalledOnce());
			expect(host.add).toHaveBeenCalledWith(expect.objectContaining({ beforeEntryId: 4 }));
			toastElement.remove();
		});

		it('says why a drop was refused', async () => {
			const { dropFiles } = renderLibrary({
				total: 10,
				first: [],
				add: vi.fn<LibraryHost['add']>().mockRejectedValue({ kind: 'busy' })
			});
			await screen.findByText('Song 0');

			dropFiles({ paths: ['/music/a.mp3'], ...atLine(3) });

			await vi.waitFor(() => expect(messages()).toHaveTextContent('Try again in a moment.'));
		});

		it('scrolls the list while the files are near its top or bottom edge, and the line follows', async () => {
			// jsdom sends no scroll event, like a webview that draws its next frame late: the line
			// has to follow the scroll of the list without one.
			vi.useFakeTimers();
			try {
				const view = renderLibrary({ total: 1_000, first: [] });
				await vi.advanceTimersByTimeAsync(0);
				await scrollTo(100 * ROW_HEIGHT);

				await view.rerender({ dragOver: { x: LIST_LEFT + 20, y: LIST_TOP + LIST_HEIGHT - 4 } });
				await vi.advanceTimersByTimeAsync(100);
				expect(list().scrollTop).toBeGreaterThan(100 * ROW_HEIGHT);
				expect(dropLine()).toHaveStyle({ top: `${lineUnder(LIST_HEIGHT - 4)}px` });

				await view.rerender({ dragOver: { x: LIST_LEFT + 20, y: LIST_TOP + 4 } });
				const scrolled = list().scrollTop;
				await vi.advanceTimersByTimeAsync(100);
				expect(list().scrollTop).toBeLessThan(scrolled);
				expect(dropLine()).toHaveStyle({ top: `${lineUnder(4)}px` });

				await view.rerender({ dragOver: atLine(5) });
				const resting = list().scrollTop;
				await vi.advanceTimersByTimeAsync(100);
				expect(list().scrollTop).toBe(resting);
			} finally {
				vi.useRealTimers();
			}
		});
	});

	describe('an add that runs', () => {
		it('shows how far it is, with "Stop"', async () => {
			renderLibrary({ imports: [importing()] });

			expect(await screen.findByText('Adding 1,200 of 3,000')).toBeInTheDocument();
			expect(button('Stop')).toBeEnabled();
		});

		it('shows that it looks for songs before it has counted them', async () => {
			renderLibrary({ imports: [importing({ total: null, done: 0 })] });

			expect(await screen.findByText('Looking for songs')).toBeInTheDocument();
		});

		it('shows the one that runs, and how many wait', async () => {
			renderLibrary({
				imports: [
					importing({ id: 1, state: 'waiting', total: null, done: 0 }),
					importing({ id: 2 }),
					importing({ id: 3, state: 'waiting', total: null, done: 0 })
				]
			});

			expect(await screen.findByText('Adding 1,200 of 3,000 · 2 more waiting')).toBeInTheDocument();
		});

		it('stops the add that shows when "Stop" is clicked, and says nothing about it afterwards', async () => {
			const { host, importsChange } = renderLibrary({ imports: [importing({ id: 7 })] });
			importsChange([importing({ id: 7, alreadyThere: 5 })]);

			await fireEvent.click(button('Stop'));

			expect(host.stopImport).toHaveBeenCalledExactlyOnceWith(7);
			importsChange([]);
			expect(messages()).toHaveTextContent(/^\s*$/);
		});

		it('says it can try again when "Stop" finds the database full, and says so of the add that ends then', async () => {
			const { host, importsChange } = renderLibrary({
				imports: [importing({ id: 7 })],
				stopImport: vi.fn<LibraryHost['stopImport']>().mockRejectedValue({ kind: 'busy' })
			});
			importsChange([importing({ id: 7, alreadyThere: 2 })]);

			await fireEvent.click(button('Stop'));

			await vi.waitFor(() => expect(messages()).toHaveTextContent('Try again in a moment.'));
			expect(host.stopImport).toHaveBeenCalledTimes(1);
			importsChange([]);
			await vi.waitFor(() =>
				expect(messages()).toHaveTextContent('2 of the 3,000 songs were already')
			);
		});

		it('says that the disk is not there, and ends the wait with "Stop"', async () => {
			const { host } = renderLibrary({
				imports: [importing({ id: 4, state: 'diskMissing', done: 0 })]
			});

			expect(messages()).toHaveTextContent(
				"The disk with these files isn't there. Streamline tries again at the next start."
			);
			await fireEvent.click(button('Stop'));
			expect(host.stopImport).toHaveBeenCalledExactlyOnceWith(4);
		});

		it('says when it stopped on an error', async () => {
			renderLibrary({ imports: [importing({ state: 'failed' })] });

			expect(messages()).toHaveTextContent(
				'Adding stopped on an error. Streamline tries again at the next start.'
			);
		});

		it('says how many of the songs were in the list already, when it is done', async () => {
			const { importsChange } = renderLibrary({ imports: [importing()] });
			importsChange([importing({ alreadyThere: 1 })]);

			importsChange([]);

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([
					toastWith('info', '1 of the 3,000 songs was already in the list. It stays where it is.')
				])
			);
			importsChange([importing({ id: 2, total: 5, alreadyThere: 3 })]);
			importsChange([]);
			await vi.waitFor(() =>
				expect(messages()).toHaveTextContent(
					'3 of the 5 songs were already in the list. They stay where they are.'
				)
			);
		});

		it('says that all of the songs were in the list already, when every one was', async () => {
			const { importsChange } = renderLibrary({ imports: [importing()] });
			importsChange([importing({ id: 2, total: 2, done: 2, alreadyThere: 2 })]);

			importsChange([]);

			await vi.waitFor(() =>
				expect(messages()).toHaveTextContent(
					'These 2 songs were already in the list. They stay where they are.'
				)
			);
			expect(messages()).not.toHaveTextContent('of the');
			importsChange([importing({ id: 3, total: 1, done: 1, alreadyThere: 1 })]);
			importsChange([]);
			await vi.waitFor(() =>
				expect(messages()).toHaveTextContent(
					'This song was already in the list. It stays where it is.'
				)
			);
			importsChange([importing({ id: 4, total: 1_200, done: 1_200, alreadyThere: 1_200 })]);
			importsChange([]);
			await vi.waitFor(() =>
				expect(messages()).toHaveTextContent(
					'These 1,200 songs were already in the list. They stay where they are.'
				)
			);
		});

		it('says nothing when none of the songs were there already', async () => {
			const { importsChange } = renderLibrary({ imports: [importing()] });
			importsChange([importing()]);

			importsChange([]);

			expect(messages()).toHaveTextContent(/^\s*$/);
		});

		it('says when there are no songs in what was added', async () => {
			const { importsChange } = renderLibrary({ imports: [importing({ total: 0, done: 0 })] });
			importsChange([importing({ total: 0, done: 0 })]);

			importsChange([]);

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([toastWith('info', 'There are no songs in what you added.')])
			);
		});
	});

	describe('a double-click on an item', () => {
		it('loads it into the deck', async () => {
			const { host } = renderLibrary();

			await fireEvent.dblClick(await row(/So What/));

			expect(host.loadSong).toHaveBeenCalledExactlyOnceWith('song-1');
			expect(messages()).toHaveTextContent(/^\s*$/);
		});

		it('loads it on Enter too', async () => {
			const { host } = renderLibrary();

			await fireEvent.keyDown(await row(/So What/), { key: 'Enter' });

			expect(host.loadSong).toHaveBeenCalledExactlyOnceWith('song-1');
		});

		it.each([
			[
				{ kind: 'playing' },
				'warning',
				'Every deck is playing, so none of them will load another song. Pause a song or fade it out first.'
			],
			[{ kind: 'noDeck' }, 'warning', 'There is no deck in this layout, so no song can load.'],
			[{ kind: 'noEngine' }, 'error', "There is no audio engine, so the deck can't load a song."],
			[{ kind: 'unknownSong' }, 'error', 'So What is no longer in the library.'],
			[{ kind: 'db', message: 'disk error' }, 'error', "Couldn't load So What."]
		])(
			'says why the deck refused it, as a toast of its own kind: %j',
			async (refusal, kind, text) => {
				renderLibrary({ loadSong: vi.fn<LibraryHost['loadSong']>().mockRejectedValue(refusal) });

				await fireEvent.dblClick(await row(/So What/));

				await vi.waitFor(() =>
					expect(openToasts()).toEqual([toastWith(kind as ModuleToast['kind'], text)])
				);
			}
		);

		it('leaves the refusal to its toast: another load neither closes it nor adds to it when the deck takes the song', async () => {
			const loadSong = vi
				.fn<LibraryHost['loadSong']>()
				.mockRejectedValueOnce({ kind: 'playing' })
				.mockResolvedValueOnce(null)
				.mockRejectedValueOnce({ kind: 'playing' });
			renderLibrary({ loadSong });
			const songRow = await row(/So What/);
			await fireEvent.dblClick(songRow);
			await vi.waitFor(() => expect(openToasts()).toHaveLength(1));

			await fireEvent.dblClick(songRow);
			await pause();
			expect(openToasts()).toHaveLength(1);

			await fireEvent.dblClick(songRow);
			await vi.waitFor(() => expect(openToasts()).toHaveLength(2));
		});
	});

	describe('what an add says when it leaves paths out and its songs end up in the list', () => {
		const gone: SkippedPath = { path: '/music/gone', reason: 'notFound' };
		const unreadable: SkippedPath = { path: '/music/gone', reason: 'unreadable' };

		/** Starts an add whose answer from the host comes when `answer` is called. */
		async function startAdd(progress: Partial<ImportProgress>) {
			let answer: (skipped: SkippedPath[]) => void = () => {};
			const view = renderLibrary({
				pickFiles: vi.fn<LibraryHost['pickFiles']>(async () => ['/music/gone', '/music/a.mp3']),
				add: vi.fn<LibraryHost['add']>(() => new Promise((resolve) => (answer = resolve)))
			});
			await fireEvent.click(button('Add files'));
			await vi.waitFor(() => expect(view.host.add).toHaveBeenCalled());
			view.importsChange([importing({ id: 2, ...progress })]);
			return {
				answer: (skipped: SkippedPath[]) => answer(skipped),
				finish: () => view.importsChange([])
			};
		}

		const orders = [
			['the answer of the host', 'the end of the add'],
			['the end of the add', 'the answer of the host']
		];

		it.each(orders)(
			'shows both the path that was left out and the note that the song was there already, %s first and then %s',
			async (first) => {
				const { answer, finish } = await startAdd({ total: 1, done: 1, alreadyThere: 1 });

				if (first === 'the end of the add') {
					finish();
					await tick();
					answer([gone]);
				} else {
					answer([gone]);
					await tick();
					finish();
				}

				await vi.waitFor(() => {
					expect(messages()).toHaveTextContent('There is nothing at /music/gone.');
					expect(messages()).toHaveTextContent('This song was already in the list.');
				});
			}
		);

		it.each(orders)(
			'shows both the path that could not be read and that there were no songs, %s first and then %s',
			async (first) => {
				const { answer, finish } = await startAdd({ total: 0, done: 0 });

				if (first === 'the end of the add') {
					finish();
					await tick();
					answer([unreadable]);
				} else {
					answer([unreadable]);
					await tick();
					finish();
				}

				await vi.waitFor(() => {
					expect(messages()).toHaveTextContent("/music/gone can't be read.");
					expect(messages()).toHaveTextContent('There are no songs in what you added.');
				});
			}
		);

		it('says the note that the song was there already as information, and the path that was left out as an error', async () => {
			const { answer, finish } = await startAdd({ total: 1, done: 1, alreadyThere: 1 });
			finish();
			answer([gone]);

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([
					toastWith('info', 'This song was already in the list.'),
					toastWith('error', 'There is nothing at /music/gone.')
				])
			);
		});
	});

	describe('the folders under an added folder that could not be read', () => {
		it('names them in one message as soon as the add says so, and the note about the songs at its end', async () => {
			const { importsChange } = renderLibrary({ imports: [importing({ id: 2, total: null })] });

			importsChange([importing({ id: 2, total: 1, done: 0, alreadyThere: 1 })]);
			expect(messages()).toHaveTextContent(/^\s*$/);
			importsChange([
				importing({
					id: 2,
					total: 1,
					done: 0,
					alreadyThere: 1,
					unreadable: ['/music/locked', '/music/other/locked']
				})
			]);

			const named = "/music/locked and /music/other/locked can't be read.";
			await vi.waitFor(() => expect(messages()).toHaveTextContent(named));
			expect(messages().querySelectorAll('p')).toHaveLength(1);
			importsChange([]);
			await vi.waitFor(() =>
				expect(messages()).toHaveTextContent('This song was already in the list.')
			);
			expect(messages()).toHaveTextContent(named);
		});

		it('names the first 3 and counts the rest, in one error', async () => {
			const { importsChange } = renderLibrary();
			const unreadable = Array.from({ length: 12 }, (_, i) => `/music/${i + 1}`);

			importsChange([importing({ id: 2, unreadable })]);

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([
					toastWith('error', "/music/1, /music/2, /music/3 and 9 more can't be read.")
				])
			);
		});

		it('names them once, however often the add changes after that', async () => {
			const { importsChange } = renderLibrary();
			const unreadable = ['/music/locked'];

			importsChange([importing({ id: 2, unreadable })]);
			importsChange([importing({ id: 2, done: 600, unreadable })]);
			importsChange([importing({ id: 2, done: 900, unreadable })]);

			await vi.waitFor(() => expect(messages()).toHaveTextContent("/music/locked can't be read."));
			expect(messages().querySelectorAll('p')).toHaveLength(1);
		});
	});

	describe('the problems that last', () => {
		const diskMissing = "The disk with these files isn't there.";
		const importFailed = 'Adding stopped on an error.';
		const listFailed = "The songs didn't load.";
		const lasting = () => openToasts().filter((toast) => toast.lasting);

		it('shows a problem that lasts once, as an error toast that stays', async () => {
			renderLibrary({ imports: [importing({ state: 'diskMissing', done: 0 })] });

			await vi.waitFor(() => expect(lasting()).toEqual([toastWith('error', diskMissing)]));
			expect(showToast).toHaveBeenCalledOnce();
		});

		it('shows "Adding stopped on an error" as a toast that stays', async () => {
			renderLibrary({ imports: [importing({ state: 'failed', done: 0 })] });

			await vi.waitFor(() => expect(lasting()).toEqual([toastWith('error', importFailed)]));
		});

		it('shows "The songs didn\'t load" as a toast that stays, and closes it when the songs load', async () => {
			let fail = true;
			const view = renderLibrary({
				page: vi.fn<LibraryHost['page']>(async (_folderId, _text, offset) => {
					if (fail) throw new Error('no page');
					return pageAt(offset, 2, [help, soWhat]);
				})
			});
			await vi.waitFor(() => expect(lasting()).toEqual([toastWith('error', listFailed)]));

			fail = false;
			await refreshList(view, 2);

			await vi.waitFor(() => expect(lasting()).toEqual([]));
		});

		it('shows two adds that stopped on the same problem once', async () => {
			renderLibrary({
				imports: [
					importing({ id: 1, state: 'diskMissing' }),
					importing({ id: 2, state: 'diskMissing' })
				]
			});

			await vi.waitFor(() => expect(lasting()).toHaveLength(1));
			expect(showToast).toHaveBeenCalledOnce();
		});

		it('shows two different problems as two toasts', async () => {
			renderLibrary({
				imports: [importing({ id: 1, state: 'diskMissing' }), importing({ id: 2, state: 'failed' })]
			});

			await vi.waitFor(() =>
				expect(lasting()).toEqual([
					toastWith('error', diskMissing),
					toastWith('error', importFailed)
				])
			);
		});

		it('closes the toast once the add is gone, so the problem is solved', async () => {
			const view = renderLibrary({
				imports: [importing({ state: 'diskMissing', done: 0 })]
			});
			await vi.waitFor(() => expect(lasting()).toHaveLength(1));

			await view.rerender({ imports: [] });

			await vi.waitFor(() => expect(lasting()).toEqual([]));
		});

		it('closes only the toast of the problem that is solved', async () => {
			const view = renderLibrary({
				imports: [importing({ id: 1, state: 'diskMissing' }), importing({ id: 2, state: 'failed' })]
			});
			await vi.waitFor(() => expect(lasting()).toHaveLength(2));

			await view.rerender({ imports: [importing({ id: 2, state: 'failed' })] });

			await vi.waitFor(() => expect(lasting()).toEqual([toastWith('error', importFailed)]));
		});

		it('shows a problem that comes back as a new toast', async () => {
			const view = renderLibrary({
				imports: [importing({ state: 'diskMissing', done: 0 })]
			});
			await vi.waitFor(() => expect(lasting()).toHaveLength(1));
			await view.rerender({ imports: [] });
			await vi.waitFor(() => expect(lasting()).toHaveLength(0));

			await view.rerender({ imports: [importing({ id: 3, state: 'diskMissing', done: 0 })] });

			await vi.waitFor(() => expect(lasting()).toEqual([toastWith('error', diskMissing)]));
			expect(showToast).toHaveBeenCalledTimes(2);
		});

		it('shows a problem that is still there at the start, open, in a window that has no toast yet', async () => {
			renderLibrary({ imports: [importing({ state: 'diskMissing', done: 0 })] });

			await vi.waitFor(() =>
				expect(showToast).toHaveBeenCalledWith(
					expect.objectContaining({
						kind: 'error',
						text: expect.stringContaining(diskMissing),
						lasting: true
					})
				)
			);
		});

		it('keeps the problem when the user does something else, and shows no countdown message of its own kind', async () => {
			renderLibrary({
				imports: [importing({ state: 'diskMissing', done: 0 })],
				pickFile: vi.fn<LibraryHost['pickFile']>().mockRejectedValue('no portal')
			});
			vi.spyOn(console, 'warn').mockImplementation(() => {});
			await vi.waitFor(() => expect(lasting()).toHaveLength(1));

			await fireEvent.click(button('Add files'));

			expect(lasting()).toHaveLength(1);
		});

		it('closes its toasts when the library goes, so none is left behind in the window', async () => {
			const view = renderLibrary({ imports: [importing({ state: 'diskMissing', done: 0 })] });
			await vi.waitFor(() => expect(lasting()).toHaveLength(1));

			view.unmount();

			expect(lasting()).toEqual([]);
		});
	});

	describe('missing files', () => {
		const gone = item(1, { title: 'Gone', missing: true });
		const dialog = () => screen.getByRole('dialog');
		const inDialog = (name: string) => within(dialog()).getByRole('button', { name });
		const menuItem = (name: string) => screen.getByRole('menuitem', { name });
		const menuNames = () =>
			within(screen.getByRole('menu', { name: 'Menu' }))
				.getAllByRole('menuitem')
				.map((entry) => entry.textContent!.trim());
		const openMenuOf = async (title: RegExp) => {
			await fireEvent.contextMenu(await row(title));
		};
		const outcome = (extra: Partial<DeleteOutcome> = {}): DeleteOutcome => ({
			deleted: 0,
			failed: [],
			removalFailed: false,
			...extra
		});

		it('checks the files of the songs in view once the list holds still, and again after a scroll', async () => {
			const { host } = renderLibrary({ total: 1_000, first: [] });
			await screen.findByText('Song 0');

			await vi.waitFor(() => expect(host.checkFiles).toHaveBeenCalledTimes(1));
			const inView = Array.from({ length: LIST_HEIGHT / ROW_HEIGHT + 6 }, (_, i) => `song-${i}`);
			expect(host.checkFiles).toHaveBeenCalledWith(inView);

			await scrollTo(450 * ROW_HEIGHT);
			await screen.findByText('Song 450');

			await vi.waitFor(() => expect(host.checkFiles).toHaveBeenCalledTimes(2));
			const checked = vi.mocked(host.checkFiles).mock.lastCall![0];
			expect(checked).toContain('song-450');
			expect(checked).not.toContain('song-0');
			expect(checked.length).toBeLessThanOrEqual(LIST_HEIGHT / ROW_HEIGHT + 12);
		});

		it('does not check again when the list reads again and the same songs are in view', async () => {
			const { host, rerender } = renderLibrary();
			await row(/So What/);
			await vi.waitFor(() => expect(host.checkFiles).toHaveBeenCalledTimes(1));

			await rerender({ revision: 2 });
			await vi.waitFor(() => expect(host.page).toHaveBeenCalledTimes(2));
			await new Promise((resolve) => setTimeout(resolve, 400));

			expect(host.checkFiles).toHaveBeenCalledTimes(1);
		});

		it('gives the error icon of a missing song the text that says why', async () => {
			renderLibrary({ first: [help, gone] });

			const icon = within(await row(/Gone/)).getByRole('img');

			expect(icon).toHaveAccessibleName("This file can't be found or read.");
			expect(icon).toHaveAttribute('title', "This file can't be found or read.");
		});

		it('turns a row grey and normal again without changing its size or place', async () => {
			let first = [help, soWhat];
			const view = renderLibrary({
				page: vi.fn<LibraryHost['page']>(async (_folderId, _text, offset) =>
					pageAt(offset, 2, first)
				)
			});
			const normal = await row(/So What/);
			const li = normal.closest('li')!;
			const classesBefore = [li.className, normal.className];

			first = [help, item(1, { title: 'So What', missing: true })];
			await view.rerender({ revision: 2 });
			await vi.waitFor(() =>
				expect(
					within(screen.getByRole('button', { name: /So What/ })).getByRole('img')
				).toBeInTheDocument()
			);

			const grey = screen.getByRole('button', { name: /So What/ });
			expect(grey.closest('li')).toBe(li);
			expect([li.className, grey.className]).toEqual(classesBefore);
			expect(li).toHaveStyle({ top: `${ROW_HEIGHT}px` });
			expect(grey.querySelector('.opacity-50')).not.toBeNull();
		});

		it('offers "Locate file" in the menu of a missing song only', async () => {
			renderLibrary({ first: [help, gone] });

			await openMenuOf(/Gone/);
			expect(menuNames()[0]).toBe('Locate file');
			await fireEvent.keyDown(menuItem('Locate file'), { key: 'Escape' });

			await openMenuOf(/Help!/);
			expect(menuNames()).not.toContain('Locate file');
		});

		it('locates the picked file and says how many songs work again', async () => {
			const { host } = renderLibrary({
				first: [help, gone],
				pickFile: vi.fn<LibraryHost['pickFile']>(async () => ['/moved/1.mp3']),
				locate: vi.fn<LibraryHost['locate']>(async () => 3)
			});
			await openMenuOf(/Gone/);

			await fireEvent.click(menuItem('Locate file'));

			await vi.waitFor(() =>
				expect(host.locate).toHaveBeenCalledExactlyOnceWith('all-media', 2, '/moved/1.mp3')
			);
			await vi.waitFor(() => expect(messages()).toHaveTextContent('3 songs work again.'));
		});

		it('says it in the singular, and says when the file was there after all', async () => {
			const locate = vi.fn<LibraryHost['locate']>().mockResolvedValueOnce(1).mockResolvedValue(0);
			renderLibrary({
				first: [help, gone],
				pickFile: vi.fn<LibraryHost['pickFile']>(async () => ['/moved/1.mp3']),
				locate
			});

			await openMenuOf(/Gone/);
			await fireEvent.click(menuItem('Locate file'));
			await vi.waitFor(() =>
				expect(openToasts()).toEqual([toastWith('success', '1 song works again.')])
			);
			await openMenuOf(/Gone/);
			await fireEvent.click(menuItem('Locate file'));

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([
					toastWith('success', '1 song works again.'),
					toastWith('info', 'The file of this song is there after all.')
				])
			);
		});

		it('locates nothing when the picker is cancelled', async () => {
			const { host } = renderLibrary({ first: [help, gone] });
			await openMenuOf(/Gone/);

			await fireEvent.click(menuItem('Locate file'));

			await vi.waitFor(() => expect(host.pickFile).toHaveBeenCalled());
			expect(host.locate).not.toHaveBeenCalled();
		});

		it('says why a located file is refused', async () => {
			renderLibrary({
				first: [help, gone],
				pickFile: vi.fn<LibraryHost['pickFile']>(async () => ['/moved/notes.txt']),
				locate: vi.fn<LibraryHost['locate']>().mockRejectedValue({
					kind: 'pathsRefused',
					paths: [{ path: '/moved/notes.txt', reason: 'notAudio' }]
				})
			});
			await openMenuOf(/Gone/);

			await fireEvent.click(menuItem('Locate file'));

			await vi.waitFor(() =>
				expect(messages()).toHaveTextContent("/moved/notes.txt isn't an audio file.")
			);
		});

		it('says a located file that is refused as one toast for all the paths with one reason', async () => {
			renderLibrary({
				first: [help, gone],
				pickFile: vi.fn<LibraryHost['pickFile']>(async () => ['/moved/notes.txt']),
				locate: vi.fn<LibraryHost['locate']>().mockRejectedValue({
					kind: 'pathsRefused',
					paths: [
						{ path: '/moved/a.txt', reason: 'notAudio' },
						{ path: '/moved/b.txt', reason: 'notAudio' }
					]
				})
			});
			await openMenuOf(/Gone/);

			await fireEvent.click(menuItem('Locate file'));

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([
					toastWith('warning', "2 paths aren't audio files: /moved/a.txt and /moved/b.txt.")
				])
			);
		});

		it('asks before it deletes from the device, with "Delete permanently" off', async () => {
			const { host } = renderLibrary();
			await fireEvent.click(await row(/Help!/));
			await fireEvent.click(await row(/So What/), { ctrlKey: true });
			await openMenuOf(/So What/);

			await fireEvent.click(menuItem('Delete from device'));

			expect(dialog()).toHaveAccessibleName('Delete from device');
			expect(dialog()).toHaveTextContent('Delete the files of 2 songs from this device?');
			expect(dialog()).toHaveTextContent('They go to the trash, and the songs leave the library.');
			expect(
				within(dialog()).getByRole('checkbox', { name: 'Delete permanently' })
			).not.toBeChecked();
			expect(inDialog('Cancel')).toHaveFocus();
			expect(host.deleteFromDevice).not.toHaveBeenCalled();
		});

		it('says in the question that the files are deleted for good once "Delete permanently" is ticked', async () => {
			renderLibrary();
			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));
			const trashNote = within(dialog()).getByText(
				'They go to the trash, and the songs leave the library.'
			);
			const permanentNote = within(dialog()).getByText(
				"They are deleted for good, and the songs leave the library. This can't be undone."
			);
			expect(trashNote).not.toHaveClass('invisible');
			expect(permanentNote).toHaveClass('invisible');

			await fireEvent.click(within(dialog()).getByRole('checkbox', { name: 'Delete permanently' }));

			expect(trashNote).toHaveClass('invisible');
			expect(permanentNote).not.toHaveClass('invisible');
		});

		it('moves the files to the trash, or deletes them for good with the box ticked', async () => {
			const deleteFromDevice = vi
				.fn<LibraryHost['deleteFromDevice']>()
				.mockResolvedValueOnce(outcome({ deleted: 1 }))
				.mockResolvedValue(outcome({ deleted: 2 }));
			renderLibrary({ deleteFromDevice });

			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));
			expect(dialog()).toHaveTextContent('Delete the file of 1 song from this device?');
			await fireEvent.click(inDialog('Delete'));
			await vi.waitFor(() =>
				expect(openToasts()).toEqual([toastWith('success', '1 file is in the trash.')])
			);
			await openMenuOf(/Help!/);
			await fireEvent.click(menuItem('Delete from device'));
			await fireEvent.click(within(dialog()).getByRole('checkbox', { name: 'Delete permanently' }));
			await fireEvent.click(inDialog('Delete'));

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([
					toastWith('success', '1 file is in the trash.'),
					toastWith('success', '2 files are deleted.')
				])
			);
			expect(deleteFromDevice.mock.calls).toEqual([
				[{ kind: 'entries', folderId: 'all-media', entryIds: [2] }, false],
				[{ kind: 'entries', folderId: 'all-media', entryIds: [1] }, true]
			]);
		});

		it('deletes nothing on "Cancel"', async () => {
			const { host } = renderLibrary();
			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));

			await fireEvent.click(inDialog('Cancel'));

			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			expect(host.deleteFromDevice).not.toHaveBeenCalled();
		});

		it('says when a drive has no trash, and then only offers to delete permanently', async () => {
			const deleteFromDevice = vi
				.fn<LibraryHost['deleteFromDevice']>()
				.mockResolvedValueOnce(
					outcome({ failed: [{ songId: 'song-1', title: 'So What', reason: 'noTrash' }] })
				)
				.mockResolvedValue(outcome({ deleted: 1 }));
			renderLibrary({ deleteFromDevice });
			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));
			await fireEvent.click(inDialog('Delete'));

			await vi.waitFor(() => expect(dialog()).toHaveAccessibleName('No trash'));
			expect(dialog()).toHaveTextContent(
				'The drive of 1 file has no trash. Delete it permanently?'
			);
			expect(dialog()).toHaveTextContent("This can't be undone.");
			expect(within(dialog()).queryByRole('checkbox')).not.toBeInTheDocument();
			expect(within(dialog()).queryByRole('button', { name: 'Delete' })).not.toBeInTheDocument();
			await fireEvent.click(inDialog('Delete permanently'));

			await vi.waitFor(() => expect(messages()).toHaveTextContent('1 file is deleted.'));
			expect(deleteFromDevice).toHaveBeenLastCalledWith(
				{ kind: 'songs', songIds: ['song-1'] },
				true
			);
		});

		it('says nothing of the first round while the question about the drive without a trash is open, and then says it', async () => {
			const deleteFromDevice = vi.fn<LibraryHost['deleteFromDevice']>().mockResolvedValueOnce(
				outcome({
					deleted: 1,
					failed: [
						{ songId: 'song-1', title: 'So What', reason: 'noTrash' },
						{ songId: 'song-0', title: 'Help!', reason: 'inDeck' }
					]
				})
			);
			deleteFromDevice.mockResolvedValue(outcome({ deleted: 1 }));
			renderLibrary({ deleteFromDevice });
			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));
			await fireEvent.click(inDialog('Delete'));
			await vi.waitFor(() => expect(dialog()).toHaveAccessibleName('No trash'));
			await pause(50);

			expect(showToast).not.toHaveBeenCalled();
			await fireEvent.click(inDialog('Delete permanently'));

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([
					toastWith('success', '1 file is in the trash.'),
					toastWith('warning', 'Help! is in a deck, so its file stays.'),
					toastWith('success', '1 file is deleted.')
				])
			);
		});

		it('says that the drive has no trash, as a warning, once that question is cancelled', async () => {
			renderLibrary({
				deleteFromDevice: vi
					.fn<LibraryHost['deleteFromDevice']>()
					.mockResolvedValue(
						outcome({ failed: [{ songId: 'song-1', title: 'So What', reason: 'noTrash' }] })
					)
			});
			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));
			await fireEvent.click(inDialog('Delete'));
			await vi.waitFor(() => expect(dialog()).toHaveAccessibleName('No trash'));
			expect(showToast).not.toHaveBeenCalled();

			await fireEvent.click(inDialog('Cancel'));

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([
					toastWith('warning', 'The drive of So What has no trash, so its file stays.')
				])
			);
		});

		it('says 300 files on a drive without a trash as one toast once that question is cancelled', async () => {
			const noTrash = Array.from({ length: 300 }, (_, i) => ({
				songId: `song-${i + 1}`,
				title: `Song ${i + 1}`,
				reason: 'noTrash' as const
			}));
			renderLibrary({
				deleteFromDevice: vi
					.fn<LibraryHost['deleteFromDevice']>()
					.mockResolvedValue(outcome({ failed: noTrash }))
			});
			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));
			await fireEvent.click(inDialog('Delete'));
			await vi.waitFor(() => expect(dialog()).toHaveAccessibleName('No trash'));

			await fireEvent.click(inDialog('Cancel'));

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([
					toastWith(
						'warning',
						'The drives of 300 songs have no trash, so their files stay: Song 1, Song 2, Song 3 and 297 more.'
					)
				])
			);
		});

		it('says the files that stay as one toast for each reason', async () => {
			const staying = (count: number, reason: 'inDeck' | 'inUse') =>
				Array.from({ length: count }, (_, i) => ({
					songId: `${reason}-${i + 1}`,
					title: `${reason} ${i + 1}`,
					reason
				}));
			renderLibrary({
				deleteFromDevice: vi
					.fn<LibraryHost['deleteFromDevice']>()
					.mockResolvedValue(outcome({ failed: [...staying(2, 'inDeck'), ...staying(2, 'inUse')] }))
			});
			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));
			await fireEvent.click(inDialog('Delete'));

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([
					toastWith(
						'warning',
						'2 songs are in a deck, so their files stay: inDeck 1 and inDeck 2.'
					),
					toastWith(
						'warning',
						'2 songs are open in another program, so their files stay: inUse 1 and inUse 2.'
					)
				])
			);
		});

		it('keeps the files of a drive without a trash when that question is cancelled', async () => {
			const deleteFromDevice = vi
				.fn<LibraryHost['deleteFromDevice']>()
				.mockResolvedValue(
					outcome({ failed: [{ songId: 'song-1', title: 'So What', reason: 'noTrash' }] })
				);
			renderLibrary({ deleteFromDevice });
			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));
			await fireEvent.click(inDialog('Delete'));
			await vi.waitFor(() => expect(dialog()).toHaveAccessibleName('No trash'));

			await fireEvent.click(inDialog('Cancel'));

			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			expect(deleteFromDevice).toHaveBeenCalledTimes(1);
		});

		it('refuses a song in a deck and says so', async () => {
			renderLibrary({
				deleteFromDevice: vi
					.fn<LibraryHost['deleteFromDevice']>()
					.mockResolvedValue(
						outcome({ failed: [{ songId: 'song-1', title: 'So What', reason: 'inDeck' }] })
					)
			});
			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));

			await fireEvent.click(inDialog('Delete'));

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([
					toastWith('warning', 'So What is in a deck, so its file stays.')
				])
			);
		});

		it('names each file that stays with why, and says when the songs of deleted files stay', async () => {
			renderLibrary({
				deleteFromDevice: vi.fn<LibraryHost['deleteFromDevice']>().mockResolvedValue(
					outcome({
						deleted: 1,
						removalFailed: true,
						failed: [
							{ songId: 'a', title: 'Open', reason: 'inUse' },
							{ songId: 'b', title: 'Away', reason: 'gone' },
							{ songId: 'c', title: 'Stuck', reason: 'failed' }
						]
					})
				)
			});
			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));

			await fireEvent.click(inDialog('Delete'));

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([
					toastWith('success', '1 file is in the trash.'),
					toastWith(
						'error',
						'The files are deleted, but their songs are still in the library. Remove them from the library.'
					),
					toastWith('warning', 'Open is open in another program, so its file stays.'),
					toastWith('error', 'Away has no file to delete any more.'),
					toastWith('error', "Couldn't delete the file of Stuck.")
				])
			);
		});

		it('says why it could not delete', async () => {
			renderLibrary({
				deleteFromDevice: vi
					.fn<LibraryHost['deleteFromDevice']>()
					.mockRejectedValue({ kind: 'db', message: 'gone' })
			});
			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));

			await fireEvent.click(inDialog('Delete'));

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([toastWith('error', "Couldn't delete the files.")])
			);
		});

		it('turns "Delete from device" off for a song whose file is gone, and "Remove from the library" still works', async () => {
			const { host } = renderLibrary({ first: [help, gone] });
			await openMenuOf(/Gone/);

			expect(menuItem('Delete from device')).toBeDisabled();
			await fireEvent.click(menuItem('Remove from the library'));
			await fireEvent.click(inDialog('Remove from the library'));

			expect(host.remove).toHaveBeenCalledExactlyOnceWith('all-media', [2]);
		});

		it('keeps "Delete from device" on when one of the selected songs has its file', async () => {
			renderLibrary({ first: [help, gone] });
			await fireEvent.click(await row(/Help!/));
			await fireEvent.click(await row(/Gone/), { ctrlKey: true });

			await openMenuOf(/Gone/);

			expect(menuItem('Delete from device')).toBeEnabled();
		});

		it('keeps the controls and the rows in place when a locate and a delete say what they did', async () => {
			renderLibrary({
				first: [help, gone],
				pickFile: vi.fn<LibraryHost['pickFile']>(async () => ['/moved/1.mp3']),
				deleteFromDevice: vi.fn<LibraryHost['deleteFromDevice']>().mockResolvedValue(
					outcome({
						failed: [
							{ songId: 'song-0', title: 'Help!', reason: 'inDeck' },
							{ songId: 'song-1', title: 'x'.repeat(400), reason: 'inUse' }
						]
					})
				)
			});
			await row(/Gone/);
			const structure = () => ({
				toolbar: screen.getByRole('searchbox').parentElement,
				list: list(),
				status: document.querySelector('[data-library-status]'),
				helpRow: screen.getByText('Help!').closest('li'),
				goneRow: screen.getByText('Gone').closest('li')
			});
			const before = structure();
			const classesBefore = Object.values(before).map((element) => element?.className);

			await openMenuOf(/Gone/);
			await fireEvent.click(menuItem('Locate file'));
			await vi.waitFor(() => expect(messages()).toHaveTextContent('1 song works again.'));
			await openMenuOf(/Help!/);
			await fireEvent.click(menuItem('Delete from device'));
			await fireEvent.click(inDialog('Delete'));
			await vi.waitFor(() => expect(messages()).toHaveTextContent('is open in another program'));

			const after = structure();
			expect(Object.values(after)).toEqual(Object.values(before));
			expect(Object.values(after).map((element) => element?.className)).toEqual(classesBefore);
			expect(after.goneRow).toHaveStyle({ top: `${ROW_HEIGHT}px` });
		});
	});

	describe('nothing jumps', () => {
		const structure = () => ({
			toolbar: screen.getByRole('searchbox').parentElement,
			list: list(),
			status: document.querySelector('[data-library-status]')
		});

		it('keeps the places of the search box, the buttons and the list when a message, a progress line and "Stop" come and go', async () => {
			const view = renderLibrary({
				imports: [],
				loadSong: vi.fn<LibraryHost['loadSong']>().mockRejectedValue({ kind: 'playing' })
			});
			await row(/So What/);
			const before = structure();
			const classesBefore = Object.values(before).map((element) => element?.className);
			const rowBefore = screen.getByText('So What').closest('li')!;

			await fireEvent.dblClick(await row(/So What/));
			await vi.waitFor(() => expect(openToasts()).toHaveLength(1));
			await view.rerender({ imports: [importing({ state: 'diskMissing' })] });
			expect(button('Stop')).toBeInTheDocument();
			await vi.waitFor(() => expect(openToasts()).toHaveLength(2));

			const after = structure();
			expect(Object.values(after)).toEqual(Object.values(before));
			expect(Object.values(after).map((element) => element?.className)).toEqual(classesBefore);
			expect(screen.getByText('So What').closest('li')).toBe(rowBefore);
			expect(screen.getByText('So What').closest('li')).toHaveStyle({ top: `${ROW_HEIGHT}px` });
		});

		it('lets only the list shrink, down to nothing, so a small window keeps the search, the buttons and the status row in view', async () => {
			renderLibrary({ imports: [importing()] });
			await row(/Help!/);

			const sizes = (element: Element | null) =>
				(element?.className ?? '').split(' ').filter((name) => /^(min-h-|shrink)/.test(name));

			expect(sizes(list())).toEqual(['min-h-0']);
			expect(list()).toHaveClass('flex-1');
			for (const fixed of [
				screen.getByRole('searchbox').parentElement,
				document.querySelector('[data-library-status]')
			]) {
				expect(sizes(fixed)).toEqual(['shrink-0']);
			}
		});

		it('has no box for messages: the window is the search row, the list and the status row, and the list has the rest', async () => {
			renderLibrary({
				loadSong: vi.fn<LibraryHost['loadSong']>().mockRejectedValue({ kind: 'playing' })
			});
			await fireEvent.dblClick(await row(/So What/));
			await vi.waitFor(() => expect(openToasts()).toHaveLength(1));

			const window = screen.getByRole('searchbox').parentElement!.parentElement!;

			expect(screen.queryByRole('status')).toBeNull();
			expect([...window.children]).toEqual([
				screen.getByRole('searchbox').parentElement,
				list().parentElement,
				document.querySelector('[data-library-status]')
			]);
		});
	});

	describe('selecting', () => {
		const selectedRows = () => screen.queryAllByRole('button', { pressed: true });
		const selectedNames = () =>
			selectedRows().map((selected) => selected.textContent!.trim().split(/\s/)[0]);

		it('selects the row that is clicked, and only that one', async () => {
			renderLibrary();

			await fireEvent.click(await row(/Help!/));
			expect(selectedNames()).toEqual(['Help!']);
			await fireEvent.click(await row(/So What/));

			expect(selectedNames()).toEqual(['So']);
			expect(await row(/Help!/)).toHaveAttribute('aria-pressed', 'false');
		});

		it('adds a row to the selection with Ctrl, and takes it out again', async () => {
			renderLibrary();
			await fireEvent.click(await row(/Help!/));

			await fireEvent.click(await row(/So What/), { ctrlKey: true });
			expect(selectedRows()).toHaveLength(2);
			await fireEvent.click(await row(/Help!/), { ctrlKey: true });

			expect(selectedNames()).toEqual(['So']);
		});

		it('does the same with Cmd on a Mac', async () => {
			renderLibrary();

			await fireEvent.click(await row(/Help!/), { metaKey: true });
			await fireEvent.click(await row(/So What/), { metaKey: true });

			expect(selectedRows()).toHaveLength(2);
		});

		it('selects the rows between the first click and the Shift-click, from the rows it has', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await fireEvent.click(await screen.findByRole('button', { name: /Song 2/ }));

			await fireEvent.click(screen.getByRole('button', { name: /Song 5/ }), { shiftKey: true });

			expect(selectedNames().length).toBe(4);
			expect(selectedRows().map((selected) => selected.textContent!.trim())).toEqual([
				'Song 2',
				'Song 3',
				'Song 4',
				'Song 5'
			]);
			expect(host.entryIds).not.toHaveBeenCalled();
			await fireEvent.click(screen.getByRole('button', { name: /Song 1/ }), { shiftKey: true });
			expect(selectedRows().map((selected) => selected.textContent!.trim())).toEqual([
				'Song 1',
				'Song 2'
			]);
		});

		it('keeps what was selected when Shift and Ctrl are held together', async () => {
			renderLibrary({ total: 10, first: [] });
			await fireEvent.click(await screen.findByRole('button', { name: /Song 0/ }));
			await fireEvent.click(screen.getByRole('button', { name: /Song 3/ }), { ctrlKey: true });

			await fireEvent.click(screen.getByRole('button', { name: /Song 5/ }), {
				shiftKey: true,
				ctrlKey: true
			});

			expect(selectedRows().map((selected) => selected.textContent!.trim())).toEqual([
				'Song 0',
				'Song 3',
				'Song 4',
				'Song 5'
			]);
		});

		it('asks the host for the entries of a range whose rows are not all there', async () => {
			const { host } = renderLibrary({ total: 1_000, first: [] });
			await fireEvent.click(await screen.findByRole('button', { name: /Song 0/ }));
			await scrollTo(450 * ROW_HEIGHT);
			const last = await screen.findByRole('button', { name: /Song 450/ });

			await fireEvent.click(last, { shiftKey: true });

			await vi.waitFor(() => expect(last).toHaveAttribute('aria-pressed', 'true'));
			expect(host.entryIds).toHaveBeenCalledExactlyOnceWith('all-media', '', 0, 1_000);
		});

		it('selects the whole list with Ctrl+A, also the rows that are not in view', async () => {
			const { host } = renderLibrary({ total: 1_000, first: [] });

			await fireEvent.keyDown(await screen.findByRole('button', { name: /Song 0/ }), {
				key: 'a',
				ctrlKey: true
			});

			await vi.waitFor(() => expect(screen.getByText(/^1,000 selected/)).toBeInTheDocument());
			expect(host.entryIds).toHaveBeenCalledExactlyOnceWith('all-media', '', 0, 1_000);
			expect(await screen.findByRole('button', { name: /Song 0/ })).toHaveAttribute(
				'aria-pressed',
				'true'
			);
		});

		it('leaves Ctrl+A to the search box, which selects its own text', async () => {
			const { host } = renderLibrary();
			await row(/Help!/);

			await fireEvent.keyDown(screen.getByRole('searchbox'), { key: 'a', ctrlKey: true });

			expect(host.entryIds).not.toHaveBeenCalled();
		});

		it('selects the list of the search with Select all, and says how many are selected', async () => {
			const page = vi.fn<LibraryHost['page']>(async (_folderId, text, offset) =>
				text === 'miles' ? pageAt(offset, 1, [soWhat]) : pageAt(offset, 2, [help, soWhat])
			);
			renderLibrary({ page });
			await row(/Help!/);
			await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'miles' } });
			await row(/So What/);

			await fireEvent.click(screen.getByRole('button', { name: 'Menu' }));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Select all' }));

			expect(await screen.findByText('1 selected · 1 song')).toBeInTheDocument();
			expect(await row(/So What/)).toHaveAttribute('aria-pressed', 'true');
		});

		it('asks the host for the entries of the search when not all of them are in the pages', async () => {
			const { host } = renderLibrary({
				total: 1_000,
				first: [],
				page: vi.fn<LibraryHost['page']>(async (_folderId, _text, offset) => pageAt(offset, 1_000))
			});
			await screen.findByText('Song 0');
			await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'song' } });
			await screen.findByText('Song 0');

			await fireEvent.keyDown(screen.getByRole('button', { name: /Song 0/ }), {
				key: 'a',
				metaKey: true
			});

			await vi.waitFor(() =>
				expect(host.entryIds).toHaveBeenCalledExactlyOnceWith('all-media', 'song', 0, 1_000)
			);
		});

		it('clears the selection on Escape, and when the search text changes', async () => {
			renderLibrary();
			await fireEvent.click(await row(/Help!/));

			await fireEvent.keyDown(await row(/Help!/), { key: 'Escape' });
			expect(selectedRows()).toHaveLength(0);
			await fireEvent.click(await row(/Help!/));
			await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'help' } });

			expect(selectedRows()).toHaveLength(0);
		});

		it('keeps the selection but makes it quieter while the window is not in focus, and brings it back', async () => {
			const view = renderLibrary();
			const help = await row(/Help!/);
			await fireEvent.click(help);
			const inFocus = help.className;

			await view.rerender({ inFocus: false });
			expect(selectedRows()).toEqual([help]);
			expect(help.className).not.toBe(inFocus);
			expect(screen.getByText('1 selected · 2 songs')).toBeInTheDocument();

			await view.rerender({ inFocus: true });
			expect(help.className).toBe(inFocus);
		});

		it('keeps the selection when the songs of the library change', async () => {
			const view = renderLibrary();
			await fireEvent.click(await row(/Help!/));

			await view.rerender({ revision: 2 });

			await vi.waitFor(() => expect(view.host.page).toHaveBeenCalledTimes(2));
			expect(selectedRows()).toHaveLength(1);
		});

		it('moves the focus with the arrow keys, selecting where it goes, and a range with Shift', async () => {
			renderLibrary({ total: 10, first: [] });
			const first = await screen.findByRole('button', { name: /Song 0/ });
			first.focus();

			await fireEvent.keyDown(first, { key: 'ArrowDown' });
			expect(screen.getByRole('button', { name: /Song 1/ })).toHaveFocus();
			expect(selectedNames()).toEqual(['Song']);
			await fireEvent.keyDown(screen.getByRole('button', { name: /Song 1/ }), {
				key: 'ArrowDown',
				shiftKey: true
			});
			await fireEvent.keyDown(screen.getByRole('button', { name: /Song 2/ }), {
				key: 'ArrowDown',
				shiftKey: true
			});

			expect(selectedRows().map((selected) => selected.textContent!.trim())).toEqual([
				'Song 1',
				'Song 2',
				'Song 3'
			]);
			await fireEvent.keyDown(screen.getByRole('button', { name: /Song 3/ }), {
				key: 'ArrowUp',
				ctrlKey: true
			});
			expect(screen.getByRole('button', { name: /Song 2/ })).toHaveFocus();
			expect(selectedRows()).toHaveLength(3);
		});

		it('says how many are selected next to how many songs there are, and takes it away again', async () => {
			renderLibrary();
			await fireEvent.click(await row(/Help!/));
			await fireEvent.click(await row(/So What/), { ctrlKey: true });

			expect(screen.getByText('2 selected · 2 songs')).toBeInTheDocument();
			await fireEvent.keyDown(await row(/So What/), { key: 'Escape' });

			expect(screen.getByText('2 songs')).toBeInTheDocument();
		});

		it('says so when the host can not give the rows of a range', async () => {
			vi.spyOn(console, 'warn').mockImplementation(() => {});
			renderLibrary({
				total: 1_000,
				first: [],
				entryIds: vi.fn<LibraryHost['entryIds']>().mockRejectedValue({ kind: 'db', message: 'x' })
			});
			await fireEvent.click(await screen.findByRole('button', { name: /Song 0/ }));
			await scrollTo(450 * ROW_HEIGHT);

			await fireEvent.click(await screen.findByRole('button', { name: /Song 450/ }), {
				shiftKey: true
			});

			await vi.waitFor(() => expect(messages()).toHaveTextContent("Couldn't select the songs."));
		});

		describe('when the host answers late', () => {
			const everyEntry = Array.from({ length: 1_000 }, (_, i) => i + 1);

			function renderWithLateAnswer() {
				const answers: ((entryIds: number[]) => void)[] = [];
				const entryIds = vi.fn<LibraryHost['entryIds']>(
					() => new Promise<number[]>((resolve) => answers.push(resolve))
				);
				const view = renderLibrary({ total: 1_000, first: [], entryIds });
				return {
					...view,
					answer: (ids: number[], asked = answers.length) => answers[asked - 1](ids)
				};
			}

			async function settle() {
				await new Promise((resolve) => setTimeout(resolve, 0));
				await tick();
			}

			async function askForAll(view: ReturnType<typeof renderWithLateAnswer>) {
				await screen.findByText('Song 0');
				await fireEvent.keyDown(screen.getByRole('button', { name: /Song 0/ }), {
					key: 'a',
					ctrlKey: true
				});
				await vi.waitFor(() => expect(view.host.entryIds).toHaveBeenCalledOnce());
			}

			it('selects nothing from the answer of "Select all" when the search text changed meanwhile', async () => {
				const view = renderWithLateAnswer();
				await askForAll(view);

				await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'song 1' } });
				view.answer(everyEntry);
				await settle();

				expect(selectedRows()).toHaveLength(0);
				expect(screen.queryByText(/ selected/)).not.toBeInTheDocument();
			});

			it('selects nothing from the answer of "Select all" when Escape cleared the selection meanwhile', async () => {
				const view = renderWithLateAnswer();
				await askForAll(view);

				await fireEvent.keyDown(screen.getByRole('button', { name: /Song 0/ }), { key: 'Escape' });
				view.answer(everyEntry);
				await settle();

				expect(selectedRows()).toHaveLength(0);
				expect(screen.queryByText(/ selected/)).not.toBeInTheDocument();
			});

			it('keeps the row the user clicked meanwhile, and not the range that comes late', async () => {
				const view = renderWithLateAnswer();
				await fireEvent.click(await screen.findByRole('button', { name: /Song 0/ }));
				await scrollTo(450 * ROW_HEIGHT);
				await fireEvent.click(await screen.findByRole('button', { name: /Song 450/ }), {
					shiftKey: true
				});
				await vi.waitFor(() => expect(view.host.entryIds).toHaveBeenCalledOnce());

				await fireEvent.click(await screen.findByRole('button', { name: /Song 452/ }));
				view.answer(everyEntry.slice(0, 451));
				await settle();

				expect(selectedRows()).toHaveLength(1);
				expect(screen.getByRole('button', { name: /Song 452/ })).toHaveAttribute(
					'aria-pressed',
					'true'
				);
			});

			async function askForTwoRanges(view: ReturnType<typeof renderWithLateAnswer>) {
				await fireEvent.click(await screen.findByRole('button', { name: /Song 0/ }));
				await scrollTo(450 * ROW_HEIGHT);
				await fireEvent.click(await screen.findByRole('button', { name: /Song 450/ }), {
					shiftKey: true
				});
				await vi.waitFor(() => expect(view.host.entryIds).toHaveBeenCalledTimes(1));
				await scrollTo(600 * ROW_HEIGHT);
				await fireEvent.click(await screen.findByRole('button', { name: /Song 600/ }), {
					shiftKey: true
				});
				await vi.waitFor(() => expect(view.host.entryIds).toHaveBeenCalledTimes(2));
			}

			it('keeps the last of two ranges when the answer of the first comes first', async () => {
				const view = renderWithLateAnswer();
				await askForTwoRanges(view);

				view.answer(everyEntry.slice(0, 451), 1);
				await settle();
				view.answer(everyEntry.slice(0, 601), 2);
				await settle();

				expect(await screen.findByText(/^601 selected/)).toBeInTheDocument();
			});

			it('keeps the last of two ranges when the answer of the first comes last', async () => {
				const view = renderWithLateAnswer();
				await askForTwoRanges(view);

				view.answer(everyEntry.slice(0, 601), 2);
				await settle();
				view.answer(everyEntry.slice(0, 451), 1);
				await settle();

				expect(await screen.findByText(/^601 selected/)).toBeInTheDocument();
			});

			it('selects nothing from two ranges when Escape cleared the selection meanwhile', async () => {
				const view = renderWithLateAnswer();
				await askForTwoRanges(view);

				await fireEvent.keyDown(screen.getByRole('button', { name: /Song 600/ }), {
					key: 'Escape'
				});
				view.answer(everyEntry.slice(0, 451), 1);
				view.answer(everyEntry.slice(0, 601), 2);
				await settle();

				expect(screen.queryByText(/ selected/)).not.toBeInTheDocument();
			});

			it('selects the answer when nothing changed meanwhile', async () => {
				const view = renderWithLateAnswer();
				await askForAll(view);

				view.answer(everyEntry);

				expect(await screen.findByText(/^1,000 selected/)).toBeInTheDocument();
			});
		});
	});

	describe('the menu', () => {
		const menu = () => screen.getByRole('menu', { name: 'Menu' });
		const menuItem = (name: string) => screen.getByRole('menuitem', { name });

		it('opens on a right click on a row, for that row, with what removes and what orders', async () => {
			renderLibrary();

			await fireEvent.contextMenu(await row(/So What/), { clientX: 50, clientY: 70 });

			expect(menu()).toHaveStyle({ left: '50px', top: '70px' });
			expect(
				within(menu())
					.getAllByRole('menuitem')
					.map((entry) => entry.textContent!.trim())
			).toEqual([
				'Copy',
				'Add to folder',
				'Remove from the library',
				'Delete from device',
				'Select all',
				'Sort all'
			]);
			expect(screen.getAllByRole('button', { pressed: true })).toHaveLength(1);
			expect(await row(/So What/)).toHaveAttribute('aria-pressed', 'true');
		});

		it('keeps the selection when the right click is on a row that is in it', async () => {
			renderLibrary();
			await fireEvent.click(await row(/Help!/));
			await fireEvent.click(await row(/So What/), { ctrlKey: true });

			await fireEvent.contextMenu(await row(/So What/));

			expect(screen.getAllByRole('button', { pressed: true })).toHaveLength(2);
		});

		it('opens from the menu key and from Shift and F10, below the row', async () => {
			renderLibrary();
			const soWhatRow = await row(/So What/);
			soWhatRow.focus();

			await fireEvent.keyDown(soWhatRow, { key: 'ContextMenu' });

			expect(menu()).toBeInTheDocument();
			expect(menuItem('Copy')).toHaveFocus();
			await fireEvent.keyDown(menuItem('Copy'), { key: 'Escape' });
			expect(menu).toThrow();
			expect(soWhatRow).toHaveFocus();
			await fireEvent.keyDown(soWhatRow, { key: 'F10', shiftKey: true });
			expect(menu()).toBeInTheDocument();
		});

		it('opens from the menu button, with what orders the list and no row to remove', async () => {
			renderLibrary();
			await row(/Help!/);

			await fireEvent.click(screen.getByRole('button', { name: 'Menu' }));

			expect(
				within(menu())
					.getAllByRole('menuitem')
					.map((entry) => entry.textContent!.trim())
			).toEqual(['Select all', 'Sort all']);
		});

		it('closes when the menu button is clicked again, and does not open once more', async () => {
			renderLibrary();
			await row(/Help!/);
			const menuButton = screen.getByRole('button', { name: 'Menu' });
			await fireEvent.click(menuButton);

			await fireEvent.pointerDown(menuButton);
			await fireEvent.click(menuButton);

			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
			await fireEvent.click(menuButton);
			expect(menu()).toBeInTheDocument();
		});

		it('opens on a right click on the list where there is no row', async () => {
			renderLibrary();
			await row(/Help!/);

			await fireEvent.contextMenu(list(), { clientX: 20, clientY: 400 });

			expect(
				within(menu())
					.getAllByRole('menuitem')
					.map((entry) => entry.textContent!.trim())
			).toEqual(['Select all', 'Sort all']);
		});

		it('has no list to select or sort when there are no songs', async () => {
			renderLibrary({ total: 0, first: [] });
			await screen.findByText('No songs yet');

			await fireEvent.click(screen.getByRole('button', { name: 'Menu' }));

			expect(menuItem('Select all')).toBeDisabled();
			expect(menuItem('Sort all')).toBeDisabled();
		});
	});

	describe('sorting', () => {
		const openSort = async () => {
			await fireEvent.click(screen.getByRole('button', { name: 'Menu' }));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Sort all' }));
		};

		it('sorts by a field, in a direction, from the menu', async () => {
			const { host } = renderLibrary();
			await row(/Help!/);
			await openSort();

			expect(
				within(screen.getByRole('menu', { name: 'Sort all' }))
					.getAllByRole('menuitem')
					.map((entry) => entry.textContent!.trim())
			).toEqual(['Title', 'Artist', 'Album', 'Length', 'File name', 'Date added', 'Shuffle']);
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Artist' }));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Descending' }));

			expect(host.sort).toHaveBeenCalledExactlyOnceWith('all-media', 'artist', 'descending');
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it.each([
			['Title', 'title'],
			['Artist', 'artist'],
			['Album', 'album'],
			['Length', 'length'],
			['File name', 'fileName'],
			['Date added', 'dateAddedToLibrary']
		])('knows %s', async (name, field) => {
			const { host } = renderLibrary();
			await row(/Help!/);
			await openSort();

			await fireEvent.click(screen.getByRole('menuitem', { name }));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Ascending' }));

			expect(host.sort).toHaveBeenCalledExactlyOnceWith('all-media', field, 'ascending');
		});

		it('shuffles the list in one choice, with no direction to pick, and shuffles again when chosen again', async () => {
			const { host } = renderLibrary();
			await row(/Help!/);
			await openSort();
			expect(screen.getByRole('menuitem', { name: 'Shuffle' })).not.toHaveAttribute(
				'aria-haspopup'
			);

			await fireEvent.click(screen.getByRole('menuitem', { name: 'Shuffle' }));

			expect(host.shuffle).toHaveBeenCalledExactlyOnceWith('all-media');
			expect(host.sort).not.toHaveBeenCalled();
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
			await openSort();
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Shuffle' }));
			expect(host.shuffle).toHaveBeenCalledTimes(2);
		});

		it('has "Shuffle" last in a folder too, after both dates', async () => {
			renderLibrary({ folders: [{ id: 'pop', name: 'Pop', children: [] }], startFolderId: 'pop' });
			await row(/Help!/);
			await openSort();

			expect(
				within(screen.getByRole('menu', { name: 'Sort all' }))
					.getAllByRole('menuitem')
					.map((entry) => entry.textContent!.trim())
					.slice(-3)
			).toEqual(['Date added to this list', 'Date added to the library', 'Shuffle']);
		});

		it('shuffles the list the menu of a song belongs to, which is the one that is open', async () => {
			const { host } = renderLibrary({
				folders: [{ id: 'pop', name: 'Pop', children: [] }],
				startFolderId: 'pop'
			});
			await fireEvent.contextMenu(await row(/Help!/));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Sort all' }));

			await fireEvent.click(screen.getByRole('menuitem', { name: 'Shuffle' }));

			expect(host.shuffle).toHaveBeenCalledExactlyOnceWith('pop');
		});

		it('is off with "Sort all" while there is search text', async () => {
			renderLibrary();
			await row(/Help!/);
			await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'help' } });
			await fireEvent.click(screen.getByRole('button', { name: 'Menu' }));

			expect(screen.getByRole('menuitem', { name: 'Sort all' })).toBeDisabled();
			expect(screen.queryByRole('menuitem', { name: 'Shuffle' })).not.toBeInTheDocument();
		});

		it('shows "Undo" after a shuffle, which puts the old order back, and takes it away when it can not', async () => {
			const view = renderLibrary();
			await row(/Help!/);
			await openSort();
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Shuffle' }));
			await view.rerender({ undoSortFolderId: 'all-media' });

			await fireEvent.click(screen.getByRole('button', { name: 'Undo' }));

			expect(view.host.undoSort).toHaveBeenCalledExactlyOnceWith('all-media');
			await view.rerender({ undoSortFolderId: null });
			expect(screen.queryByRole('button', { name: 'Undo' })).not.toBeInTheDocument();
		});

		it('says why a shuffle failed', async () => {
			renderLibrary({
				shuffle: vi.fn<LibraryHost['shuffle']>().mockRejectedValue({ kind: 'busy' })
			});
			await row(/Help!/);
			await openSort();

			await fireEvent.click(screen.getByRole('menuitem', { name: 'Shuffle' }));

			await vi.waitFor(() => expect(messages()).toHaveTextContent('Try again in a moment.'));
		});

		it('says it could not shuffle the list when the host gives no reason', async () => {
			renderLibrary({
				shuffle: vi.fn<LibraryHost['shuffle']>().mockRejectedValue(new Error('no'))
			});
			await row(/Help!/);
			await openSort();

			await fireEvent.click(screen.getByRole('menuitem', { name: 'Shuffle' }));

			await vi.waitFor(() => expect(messages()).toHaveTextContent("Couldn't shuffle the list."));
		});

		it('says the undo of a sort or a shuffle failed when the host gives no reason', async () => {
			renderLibrary({
				canUndoSort: true,
				undoSort: vi.fn<LibraryHost['undoSort']>().mockRejectedValue(new Error('no'))
			});
			await row(/Help!/);

			await fireEvent.click(screen.getByRole('button', { name: 'Undo' }));

			await vi.waitFor(() =>
				expect(messages()).toHaveTextContent("Couldn't undo the sort or shuffle.")
			);
		});

		it('is off while there is search text, and back when it is cleared', async () => {
			renderLibrary();
			await row(/Help!/);
			const searchbox = screen.getByRole('searchbox');

			await fireEvent.input(searchbox, { target: { value: 'help' } });
			await fireEvent.click(screen.getByRole('button', { name: 'Menu' }));
			expect(screen.getByRole('menuitem', { name: 'Sort all' })).toBeDisabled();
			await fireEvent.keyDown(screen.getByRole('menuitem', { name: 'Select all' }), {
				key: 'Escape'
			});
			await fireEvent.input(searchbox, { target: { value: '  ' } });
			await fireEvent.click(screen.getByRole('button', { name: 'Menu' }));

			expect(screen.getByRole('menuitem', { name: 'Sort all' })).toBeEnabled();
		});

		it('says why a sort failed', async () => {
			renderLibrary({ sort: vi.fn<LibraryHost['sort']>().mockRejectedValue({ kind: 'busy' }) });
			await row(/Help!/);
			await openSort();

			await fireEvent.click(screen.getByRole('menuitem', { name: 'Title' }));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Ascending' }));

			await vi.waitFor(() => expect(messages()).toHaveTextContent('Try again in a moment.'));
		});

		it('shows "Undo" while the host says the sort can be undone, and takes it away when it can not', async () => {
			const view = renderLibrary();
			await row(/Help!/);
			expect(screen.queryByRole('button', { name: 'Undo' })).not.toBeInTheDocument();

			await view.rerender({ undoSortFolderId: 'all-media' });
			expect(screen.getByRole('button', { name: 'Undo' })).toBeInTheDocument();
			await view.rerender({ undoSortFolderId: null });

			expect(screen.queryByRole('button', { name: 'Undo' })).not.toBeInTheDocument();
		});

		it('puts the old order back with "Undo", also while searching', async () => {
			const { host } = renderLibrary({ canUndoSort: true });
			await row(/Help!/);
			await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'help' } });

			await fireEvent.click(screen.getByRole('button', { name: 'Undo' }));

			expect(host.undoSort).toHaveBeenCalledOnce();
		});

		it.each([
			['Ctrl+Z', { ctrlKey: true }],
			['Cmd+Z', { metaKey: true }]
		])('puts the old order back with %s', async (_name, modifier) => {
			const { host } = renderLibrary({ canUndoSort: true });

			const allowed = await fireEvent.keyDown(await row(/Help!/), { key: 'z', ...modifier });

			expect(host.undoSort).toHaveBeenCalledOnce();
			expect(allowed).toBe(false);
		});

		it('puts the old order back with Ctrl+Z from the menu button too, and with the caps lock on', async () => {
			const { host } = renderLibrary({ canUndoSort: true });
			await row(/Help!/);

			await fireEvent.keyDown(screen.getByRole('button', { name: 'Menu' }), {
				key: 'Z',
				ctrlKey: true
			});

			expect(host.undoSort).toHaveBeenCalledOnce();
		});

		it('leaves Ctrl+Z alone while there is nothing to undo', async () => {
			const { host } = renderLibrary({ canUndoSort: false });

			const allowed = await fireEvent.keyDown(await row(/Help!/), { key: 'z', ctrlKey: true });

			expect(host.undoSort).not.toHaveBeenCalled();
			expect(allowed).toBe(true);
		});

		it('leaves Ctrl+Z to the search box, which undoes its own text', async () => {
			const { host } = renderLibrary({ canUndoSort: true });
			await row(/Help!/);

			const allowed = await fireEvent.keyDown(screen.getByRole('searchbox'), {
				key: 'z',
				ctrlKey: true
			});

			expect(host.undoSort).not.toHaveBeenCalled();
			expect(allowed).toBe(true);
		});

		it('leaves Ctrl+Z alone while the question about removing is open', async () => {
			const { host } = renderLibrary({ canUndoSort: true });
			await fireEvent.contextMenu(await row(/Help!/));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Remove from the library' }));

			await fireEvent.keyDown(screen.getByRole('button', { name: 'Cancel' }), {
				key: 'z',
				ctrlKey: true
			});

			expect(host.undoSort).not.toHaveBeenCalled();
		});

		it('leaves Ctrl+Shift+Z and Alt+Ctrl+Z alone', async () => {
			const { host } = renderLibrary({ canUndoSort: true });
			const first = await row(/Help!/);

			await fireEvent.keyDown(first, { key: 'z', ctrlKey: true, shiftKey: true });
			await fireEvent.keyDown(first, { key: 'z', ctrlKey: true, altKey: true });

			expect(host.undoSort).not.toHaveBeenCalled();
		});

		it('says so when there was nothing to undo any more', async () => {
			renderLibrary({
				canUndoSort: true,
				undoSort: vi.fn<LibraryHost['undoSort']>().mockRejectedValue({ kind: 'nothingToUndo' })
			});
			await row(/Help!/);

			await fireEvent.click(screen.getByRole('button', { name: 'Undo' }));

			await vi.waitFor(() =>
				expect(messages()).toHaveTextContent('There is nothing to undo any more.')
			);
		});

		it('keeps the selection through a sort', async () => {
			renderLibrary();
			await fireEvent.click(await row(/Help!/));
			await openSort();

			await fireEvent.click(screen.getByRole('menuitem', { name: 'Title' }));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Ascending' }));

			expect(await row(/Help!/)).toHaveAttribute('aria-pressed', 'true');
		});
	});

	describe('copying text', () => {
		const noArtist = item(2, { title: 'Untitled', path: '/music/Untitled.mp3' });
		const menuItems = (label: string) =>
			within(screen.getByRole('menu', { name: label }))
				.getAllByRole('menuitem')
				.map((entry) => entry.textContent!.trim());
		const openCopy = async (title: RegExp) => {
			await fireEvent.contextMenu(await row(title));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Copy' }));
		};

		it('has "Copy" in the menu of a song, with the four texts, and not in the menu of the list', async () => {
			renderLibrary();
			await fireEvent.contextMenu(await row(/So What/));

			expect(menuItems('Menu')).toContain('Copy');
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Copy' }));
			expect(menuItems('Copy')).toEqual(['Title', 'Artist', 'Artist - Title', 'File location']);
			await fireEvent.keyDown(screen.getByRole('menuitem', { name: 'Title' }), { key: 'Escape' });
			await fireEvent.keyDown(screen.getByRole('menuitem', { name: 'Copy' }), { key: 'Escape' });

			await fireEvent.contextMenu(list(), { clientX: 20, clientY: 400 });
			expect(menuItems('Menu')).toEqual(['Select all', 'Sort all']);
			await fireEvent.keyDown(screen.getByRole('menuitem', { name: 'Select all' }), {
				key: 'Escape'
			});
			await fireEvent.click(screen.getByRole('button', { name: 'Menu' }));
			expect(screen.queryByRole('menuitem', { name: 'Copy' })).not.toBeInTheDocument();
		});

		it.each([
			['Title', 'title'],
			['Artist', 'artist'],
			['Artist - Title', 'artistAndTitle'],
			['File location', 'fileLocation']
		] as const)('copies the %s of the selected song', async (name, what) => {
			const { host } = renderLibrary();
			await openCopy(/So What/);

			await fireEvent.click(screen.getByRole('menuitem', { name }));

			expect(host.copy).toHaveBeenCalledExactlyOnceWith('all-media', [2], what);
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('copies every selected song, which can be more than the songs that are loaded', async () => {
			const { host } = renderLibrary({ total: 1_000 });
			await row(/Help!/);
			await fireEvent.keyDown(document.body, { key: 'a', ctrlKey: true });
			await vi.waitFor(() => expect(screen.getByText(/1,000 selected/)).toBeInTheDocument());

			await openCopy(/So What/);
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Title' }));

			expect(host.copy).toHaveBeenCalledOnce();
			const [folderId, entryIds, what] = vi.mocked(host.copy).mock.calls[0];
			expect([folderId, what]).toEqual(['all-media', 'title']);
			expect([...entryIds].sort((a, b) => a - b)).toEqual(
				Array.from({ length: 1_000 }, (_, index) => index + 1)
			);
		});

		it('copies from the list that is open', async () => {
			const { host } = renderLibrary({
				folders: [{ id: 'pop', name: 'Pop', children: [] }],
				startFolderId: 'pop'
			});
			await openCopy(/So What/);

			await fireEvent.click(screen.getByRole('menuitem', { name: 'File location' }));

			expect(host.copy).toHaveBeenCalledExactlyOnceWith('pop', [2], 'fileLocation');
		});

		it('works by keyboard: the menu key, Right opens "Copy", Enter chooses, and the focus goes back to the song', async () => {
			const { host } = renderLibrary();
			const soWhatRow = await row(/So What/);
			soWhatRow.focus();

			await fireEvent.keyDown(soWhatRow, { key: 'ContextMenu' });
			await fireEvent.keyDown(screen.getByRole('menuitem', { name: 'Copy' }), {
				key: 'ArrowRight'
			});
			expect(screen.getByRole('menuitem', { name: 'Title' })).toHaveFocus();
			await fireEvent.keyDown(screen.getByRole('menuitem', { name: 'Title' }), { key: 'Enter' });

			expect(host.copy).toHaveBeenCalledExactlyOnceWith('all-media', [2], 'title');
			await vi.waitFor(() => expect(soWhatRow).toHaveFocus());
		});

		it('turns "Artist" off for one song that has no artist, and leaves the other choices on', async () => {
			renderLibrary({ total: 3, first: [help, soWhat, noArtist] });
			await openCopy(/Untitled/);

			expect(screen.getByRole('menuitem', { name: 'Artist' })).toBeDisabled();
			expect(screen.getByRole('menuitem', { name: 'Title' })).toBeEnabled();
			expect(screen.getByRole('menuitem', { name: 'Artist - Title' })).toBeEnabled();
			expect(screen.getByRole('menuitem', { name: 'File location' })).toBeEnabled();
		});

		it('leaves "Artist" on for several songs, even when one has no artist', async () => {
			renderLibrary({ total: 3, first: [help, soWhat, noArtist] });
			await fireEvent.click(await row(/Help!/));
			await fireEvent.click(await row(/Untitled/), { ctrlKey: true });
			await openCopy(/Untitled/);

			expect(screen.getByRole('menuitem', { name: 'Artist' })).toBeEnabled();
		});

		it('is also in the menu of a song whose file is missing, where "File location" still works', async () => {
			const { host } = renderLibrary({
				total: 1,
				first: [item(0, { title: 'Gone', path: '/music/Gone.mp3', missing: true })]
			});
			await openCopy(/Gone/);

			await fireEvent.click(screen.getByRole('menuitem', { name: 'File location' }));

			expect(host.copy).toHaveBeenCalledExactlyOnceWith('all-media', [1], 'fileLocation');
		});

		it('says nothing when the copy works, and says "Couldn\'t copy." when it fails', async () => {
			const { host } = renderLibrary();
			await openCopy(/So What/);
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Title' }));
			await vi.waitFor(() => expect(host.copy).toHaveBeenCalledOnce());
			expect(messages()).toHaveTextContent(/^\s*$/);

			vi.mocked(host.copy).mockRejectedValueOnce(new Error('no clipboard'));
			await openCopy(/So What/);
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Title' }));

			await vi.waitFor(() => expect(messages()).toHaveTextContent("Couldn't copy."));
		});

		it('says to try again when the host is busy', async () => {
			renderLibrary({ copy: vi.fn<LibraryHost['copy']>().mockRejectedValue({ kind: 'busy' }) });
			await openCopy(/So What/);

			await fireEvent.click(screen.getByRole('menuitem', { name: 'Title' }));

			await vi.waitFor(() => expect(messages()).toHaveTextContent('Try again in a moment.'));
		});
	});

	describe('removing from the library', () => {
		const askToRemove = async () => {
			await fireEvent.keyDown(await row(/So What/), { key: 'ContextMenu' });
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Remove from the library' }));
		};

		it('asks first, and says that the files stay on disk', async () => {
			const { host } = renderLibrary();
			await fireEvent.click(await row(/Help!/));
			await fireEvent.click(await row(/So What/), { ctrlKey: true });

			await askToRemove();

			const dialog = screen.getByRole('dialog', { name: 'Remove from the library' });
			expect(dialog).toHaveTextContent('Remove 2 songs from the library?');
			expect(dialog).toHaveTextContent('The files stay on your disk.');
			expect(within(dialog).getByRole('button', { name: 'Cancel' })).toHaveFocus();
			expect(host.remove).not.toHaveBeenCalled();
		});

		it('says it in the singular for one song', async () => {
			renderLibrary();

			await askToRemove();

			expect(screen.getByRole('dialog')).toHaveTextContent('Remove 1 song from the library?');
		});

		it('removes the selected entries when the user confirms, and clears the selection', async () => {
			const { host } = renderLibrary();
			await fireEvent.click(await row(/Help!/));
			await fireEvent.click(await row(/So What/), { ctrlKey: true });
			await askToRemove();

			await fireEvent.click(
				within(screen.getByRole('dialog')).getByRole('button', {
					name: 'Remove from the library'
				})
			);

			expect(host.remove).toHaveBeenCalledExactlyOnceWith('all-media', [1, 2]);
			await vi.waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument());
			expect(screen.queryAllByRole('button', { pressed: true })).toHaveLength(0);
		});

		it('removes nothing on "Cancel" and on Escape, and keeps the selection', async () => {
			const { host } = renderLibrary();
			await askToRemove();

			await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			await askToRemove();
			await fireEvent.keyDown(window, { key: 'Escape' });

			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			expect(host.remove).not.toHaveBeenCalled();
			expect(await row(/So What/)).toHaveAttribute('aria-pressed', 'true');
		});

		it('gives the focus back to the row it came from', async () => {
			renderLibrary();
			await askToRemove();

			await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));

			await vi.waitFor(() => expect(screen.getByRole('button', { name: /So What/ })).toHaveFocus());
		});

		describe('that takes a while', () => {
			let finish: () => void;
			let setInFocus: (inFocus: boolean) => Promise<void>;

			beforeEach(async () => {
				const { rerender } = renderLibrary({
					remove: vi.fn<LibraryHost['remove']>(
						() => new Promise((resolve) => (finish = () => resolve(null)))
					)
				});
				setInFocus = (inFocus) => rerender({ inFocus });
				await askToRemove();
				await fireEvent.click(
					within(screen.getByRole('dialog')).getByRole('button', {
						name: 'Remove from the library'
					})
				);
			});

			const isDone = () =>
				vi.waitFor(() => expect(screen.queryAllByRole('button', { pressed: true })).toEqual([]));

			it('leaves the focus alone when the user went to another window, also to a plain part of it', async () => {
				(document.activeElement as HTMLElement).blur();
				await setInFocus(false);

				finish();
				await isDone();
				await tick();

				expect(document.body).toHaveFocus();
			});

			it('leaves the focus in a menu the user opened meanwhile, which stays open', async () => {
				await fireEvent.contextMenu(await row(/Help!/));
				const menu = screen.getByRole('menu');

				finish();
				await isDone();
				await tick();

				expect(menu).toContainElement(document.activeElement as HTMLElement);
			});
		});

		it('says why it could not remove, and keeps the selection', async () => {
			renderLibrary({ remove: vi.fn<LibraryHost['remove']>().mockRejectedValue({ kind: 'busy' }) });
			await askToRemove();

			await fireEvent.click(
				within(screen.getByRole('dialog')).getByRole('button', {
					name: 'Remove from the library'
				})
			);

			await vi.waitFor(() => expect(messages()).toHaveTextContent('Try again in a moment.'));
			expect(await row(/So What/)).toHaveAttribute('aria-pressed', 'true');
		});
	});

	describe('moving songs with Alt and the arrow keys', () => {
		const songRow = (index: number) => screen.findByRole('button', { name: `Song ${index}` });
		const select = async (...indexes: number[]) => {
			for (const [position, index] of indexes.entries()) {
				await fireEvent.click(await songRow(index), { ctrlKey: position > 0 });
			}
		};
		const altArrow = async (target: HTMLElement, key: 'ArrowUp' | 'ArrowDown') => {
			const allowed = await fireEvent.keyDown(target, { key, altKey: true });
			await pause();
			return allowed;
		};

		it('moves the selected song one place up', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await select(3);

			const allowed = await altArrow(await songRow(3), 'ArrowUp');

			expect(host.move).toHaveBeenCalledExactlyOnceWith('all-media', [4], 2);
			expect(allowed).toBe(false);
		});

		it('moves the selected song one place down', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await select(3);

			await altArrow(await songRow(3), 'ArrowDown');

			expect(host.move).toHaveBeenCalledExactlyOnceWith('all-media', [4], 5);
		});

		it('moves songs that sit together as one block', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await select(2, 3, 4);

			await altArrow(await songRow(3), 'ArrowUp');
			await vi.waitFor(() => expect(host.move).toHaveBeenCalledTimes(1));
			await altArrow(await songRow(3), 'ArrowDown');

			expect(host.move).toHaveBeenNthCalledWith(1, 'all-media', [3, 4, 5], 1);
			await vi.waitFor(() =>
				expect(host.move).toHaveBeenNthCalledWith(2, 'all-media', [3, 4, 5], 6)
			);
		});

		it('moves songs that are apart each one place, and keeps the gaps between them', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await select(2, 6);

			await altArrow(await songRow(2), 'ArrowDown');

			await vi.waitFor(() => expect(host.move).toHaveBeenCalledTimes(2));
			expect(host.move).toHaveBeenNthCalledWith(1, 'all-media', [3], 4);
			expect(host.move).toHaveBeenNthCalledWith(2, 'all-media', [7], 8);
		});

		it('moves each block of songs one place up on its own, with the gaps kept', async () => {
			const { host } = renderLibrary({ total: 12, first: [] });
			await select(2, 3, 5, 8, 9);

			await altArrow(await songRow(2), 'ArrowUp');

			await vi.waitFor(() => expect(host.move).toHaveBeenCalledTimes(3));
			expect(host.move).toHaveBeenNthCalledWith(1, 'all-media', [3, 4], 1);
			expect(host.move).toHaveBeenNthCalledWith(2, 'all-media', [6], 4);
			expect(host.move).toHaveBeenNthCalledWith(3, 'all-media', [9, 10], 7);
		});

		it('leaves the songs at the top where they are and moves the others up', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await select(0, 1, 4);

			await altArrow(await songRow(0), 'ArrowUp');

			await vi.waitFor(() =>
				expect(host.move).toHaveBeenCalledExactlyOnceWith('all-media', [5], 3)
			);
		});

		it('leaves the songs at the bottom where they are and moves the others down', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await select(5, 8, 9);

			await altArrow(await songRow(5), 'ArrowDown');

			await vi.waitFor(() =>
				expect(host.move).toHaveBeenCalledExactlyOnceWith('all-media', [6], 7)
			);
		});

		it('moves nothing when every selected song is at the top', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await select(0, 1);

			await altArrow(await songRow(0), 'ArrowUp');

			expect(host.move).not.toHaveBeenCalled();
		});

		it('stops at the first move that fails', async () => {
			const move = vi.fn<LibraryHost['move']>().mockRejectedValue({ kind: 'listChanged' });
			renderLibrary({ total: 10, first: [], move });
			await select(2, 6);

			await altArrow(await songRow(2), 'ArrowUp');

			await vi.waitFor(() =>
				expect(messages()).toHaveTextContent('The list changed while you did that. Try again.')
			);
			expect(move).toHaveBeenCalledOnce();
		});

		it('keeps the selection', async () => {
			renderLibrary({ total: 10, first: [] });
			await select(2, 3);

			await altArrow(await songRow(2), 'ArrowUp');

			await vi.waitFor(() => expect(screen.getByText(/^2 selected/)).toBeInTheDocument());
			expect(await songRow(2)).toHaveAttribute('aria-pressed', 'true');
			expect(await songRow(3)).toHaveAttribute('aria-pressed', 'true');
		});

		it('does nothing at the top or the bottom of the list, and without a selection', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await select(0);
			await altArrow(await songRow(0), 'ArrowUp');
			await select(9);
			await altArrow(await songRow(9), 'ArrowDown');
			await fireEvent.keyDown(await songRow(5), { key: 'Escape' });

			await altArrow(await songRow(5), 'ArrowDown');

			expect(host.move).not.toHaveBeenCalled();
		});

		it('does nothing while there is search text', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await select(3);
			await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'song' } });
			await select(3);

			await altArrow(await songRow(3), 'ArrowUp');

			expect(host.move).not.toHaveBeenCalled();
		});

		it('finds the places of a selection that is not all in the pages from the host', async () => {
			const { host } = renderLibrary({ total: 1_000, first: [] });
			await select(0);
			await scrollTo(450 * ROW_HEIGHT);
			await fireEvent.click(await songRow(450), { shiftKey: true });
			await vi.waitFor(() => expect(screen.getByText('451 selected · 1,000 songs')).toBeVisible());
			vi.mocked(host.entryIds).mockClear();

			await altArrow(await songRow(450), 'ArrowDown');

			await vi.waitFor(() =>
				expect(host.move).toHaveBeenCalledExactlyOnceWith(
					'all-media',
					Array.from({ length: 451 }, (_, index) => index + 1),
					452
				)
			);
			expect(host.entryIds).toHaveBeenCalledExactlyOnceWith('all-media', '', 0, 2 ** 32 - 1);
		});

		it('moves the song back when the list does not show the first move yet', async () => {
			const list = Array.from({ length: 10 }, (_, index) => index + 1);
			const move = vi.fn<LibraryHost['move']>(async () => {
				list.splice(2, 2, 4, 3);
				return null;
			});
			renderLibrary({ total: 10, first: [], move, entryIds: async () => [...list] });
			await select(2);

			await altArrow(await songRow(2), 'ArrowDown');
			await altArrow(await songRow(2), 'ArrowUp');

			expect(move).toHaveBeenCalledTimes(2);
			expect(move).toHaveBeenNthCalledWith(1, 'all-media', [3], 4);
			expect(move).toHaveBeenNthCalledWith(2, 'all-media', [3], 2);
		});

		it('moves the songs that were selected at the press, and leaves the focus on a song that was clicked since', async () => {
			let answer!: (entryIds: number[]) => void;
			const entryIds = vi.fn<LibraryHost['entryIds']>(
				() => new Promise((resolve) => (answer = resolve))
			);
			const { host } = renderLibrary({ total: 10, first: [], entryIds });
			await select(3);

			await altArrow(await songRow(3), 'ArrowDown');
			await select(7);
			(await songRow(7)).focus();
			answer(Array.from({ length: 10 }, (_, index) => index + 1));
			await pause();

			expect(host.move).toHaveBeenCalledExactlyOnceWith('all-media', [4], 5);
			expect(await songRow(7)).toHaveFocus();
		});

		it('moves nothing when the list can not be read, and says so for every press that reads it', async () => {
			const { host } = renderLibrary({
				total: 10,
				first: [],
				entryIds: vi.fn<LibraryHost['entryIds']>().mockRejectedValue({ kind: 'listChanged' })
			});
			await select(3);

			await altArrow(await songRow(3), 'ArrowUp');
			await altArrow(await songRow(3), 'ArrowUp');

			expect(openToasts()).toEqual([
				toastWith('warning', 'The list changed while you did that. Try again.'),
				toastWith('warning', 'The list changed while you did that. Try again.')
			]);
			expect(host.move).not.toHaveBeenCalled();
		});

		describe('when a key is pressed while songs are moving', () => {
			const LIST_CHANGED = 'The list changed while you did that. Try again.';

			it('moves the songs one place for every press, in the order of the presses', async () => {
				const { move, finishMove, list } = renderWithSlowMoves();
				await select(2);

				for (let press = 0; press < 3; press++) await altArrow(await songRow(2), 'ArrowDown');
				expect(move).toHaveBeenCalledOnce();
				for (const turn of [1, 2, 3]) await finishMove(turn);

				expect(list).toEqual([1, 2, 4, 5, 6, 3, 7, 8, 9, 10]);
			});

			it('moves the song back when the first move is still on its way', async () => {
				const { move, finishMove, list } = renderWithSlowMoves();
				await select(2);

				await altArrow(await songRow(2), 'ArrowDown');
				await altArrow(await songRow(2), 'ArrowUp');
				await finishMove(1);
				await finishMove(2);

				expect(move).toHaveBeenNthCalledWith(2, 'all-media', [3], 2);
				expect(list).toEqual([1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
			});

			it('puts the focus on the row where the song went after the last move', async () => {
				const { finishMove } = renderWithSlowMoves();
				await select(2);

				await altArrow(await songRow(2), 'ArrowDown');
				await altArrow(await songRow(2), 'ArrowDown');
				await finishMove(1);
				await finishMove(2);

				await vi.waitFor(() =>
					expect(document.querySelector('li[data-index="4"] button')).toHaveFocus()
				);
			});

			it('ignores a key that is held down while songs move, so a held key stops when it is let go', async () => {
				const { move, finishMove } = renderWithSlowMoves();
				const holdDown = async () =>
					fireEvent.keyDown(await songRow(2), { key: 'ArrowDown', altKey: true, repeat: true });
				await select(2);

				await altArrow(await songRow(2), 'ArrowDown');
				await holdDown();
				await holdDown();
				await finishMove(1);
				await pause();
				expect(move).toHaveBeenCalledOnce();
				await holdDown();
				await finishMove(2);
				await pause();

				expect(move).toHaveBeenCalledTimes(2);
			});

			it('moves the songs that were selected at each press', async () => {
				const { move, finishMove, list } = renderWithSlowMoves();
				await select(2);

				await altArrow(await songRow(2), 'ArrowDown');
				await select(7);
				await altArrow(await songRow(7), 'ArrowUp');
				await finishMove(1);
				await finishMove(2);

				expect(move).toHaveBeenNthCalledWith(1, 'all-media', [3], 4);
				expect(move).toHaveBeenNthCalledWith(2, 'all-media', [8], 6);
				expect(list).toEqual([1, 2, 4, 3, 5, 6, 8, 7, 9, 10]);
			});

			it('moves the songs one place from where they are when it is their turn, after the list was sorted in another window', async () => {
				const { move, finishMove, list } = renderWithSlowMoves();
				await select(2);

				await altArrow(await songRow(2), 'ArrowDown');
				await altArrow(await songRow(2), 'ArrowDown');
				list.reverse();
				await finishMove(1);
				await finishMove(2);

				expect(move).toHaveBeenNthCalledWith(2, 'all-media', [3], 8);
			});

			it('moves nothing for a press when its songs have left the list by its turn', async () => {
				const { move, entryIds, finishMove, list } = renderWithSlowMoves();
				await select(2);

				await altArrow(await songRow(2), 'ArrowDown');
				await altArrow(await songRow(2), 'ArrowDown');
				list.splice(list.indexOf(3), 1);
				await finishMove(1);
				await vi.waitFor(() => expect(entryIds).toHaveBeenCalledTimes(2));
				await pause();

				expect(move).toHaveBeenCalledOnce();
			});

			it('drops the presses that wait when a move fails, and takes a new press after that', async () => {
				const { move, finishMove, failMove } = renderWithSlowMoves();
				await select(2);

				await altArrow(await songRow(2), 'ArrowDown');
				await altArrow(await songRow(2), 'ArrowDown');
				await failMove(1);
				await vi.waitFor(() => expect(messages()).toHaveTextContent(LIST_CHANGED));
				await pause();
				expect(move).toHaveBeenCalledOnce();
				await altArrow(await songRow(2), 'ArrowDown');
				await finishMove(2);

				expect(move).toHaveBeenCalledTimes(2);
			});

			it('drops the presses that wait when the list can not be read, and says so once', async () => {
				let fail!: (error: unknown) => void;
				const entryIds = vi.fn<LibraryHost['entryIds']>(
					() => new Promise((_resolve, reject) => (fail = reject))
				);
				const { host } = renderLibrary({ total: 10, first: [], entryIds });
				await select(3);

				await altArrow(await songRow(3), 'ArrowUp');
				await altArrow(await songRow(3), 'ArrowUp');
				fail({ kind: 'listChanged' });
				await pause();

				expect(entryIds).toHaveBeenCalledOnce();
				expect(host.move).not.toHaveBeenCalled();
				expect(openToasts()).toEqual([toastWith('warning', LIST_CHANGED)]);
			});

			it('moves the songs in the folder where the press was made, after another folder was opened', async () => {
				const { move, entryIds, finishMove } = renderWithSlowMoves({
					folders: [{ id: 'pop', name: 'Pop', children: [] }]
				});
				await select(2);

				await altArrow(await songRow(2), 'ArrowDown');
				await altArrow(await songRow(2), 'ArrowDown');
				await fireEvent.click(button('Pop'));
				await finishMove(1);
				await finishMove(2);

				expect(move).toHaveBeenNthCalledWith(2, 'all-media', [3], 5);
				expect(entryIds).toHaveBeenLastCalledWith('all-media', '', 0, 2 ** 32 - 1);
			});

			describe('when the user changes the order of the list after the press', () => {
				const openSort = async () => {
					await fireEvent.click(screen.getByRole('button', { name: 'Menu' }));
					await fireEvent.click(screen.getByRole('menuitem', { name: 'Sort all' }));
				};

				async function pressTwiceThen(reorder: () => Promise<void>, options: RenderOptions = {}) {
					const view = renderWithSlowMoves(options);
					await select(2);
					await altArrow(await songRow(2), 'ArrowDown');
					await altArrow(await songRow(2), 'ArrowDown');
					await reorder();
					await view.finishMove(1);
					await pause();
					return view;
				}

				it('drops the presses that wait when the list is sorted, and the move that runs ends', async () => {
					const { move, entryIds } = await pressTwiceThen(async () => {
						await openSort();
						await fireEvent.click(screen.getByRole('menuitem', { name: 'Title' }));
						await fireEvent.click(screen.getByRole('menuitem', { name: 'Ascending' }));
					});

					expect(move).toHaveBeenCalledOnce();
					expect(entryIds).toHaveBeenCalledOnce();
				});

				it('drops the presses that wait when the list is shuffled', async () => {
					const { move } = await pressTwiceThen(async () => {
						await openSort();
						await fireEvent.click(screen.getByRole('menuitem', { name: 'Shuffle' }));
					});

					expect(move).toHaveBeenCalledOnce();
				});

				it('drops the presses that wait when a sort is undone', async () => {
					const { move } = await pressTwiceThen(
						async () => {
							await fireEvent.click(screen.getByRole('button', { name: 'Undo' }));
						},
						{ canUndoSort: true }
					);

					expect(move).toHaveBeenCalledOnce();
				});

				it('keeps the presses that wait when the user undoes a sort of the folders', async () => {
					const { move, finishMove } = await pressTwiceThen(
						async () => {
							await fireEvent.click(screen.getByRole('button', { name: 'Undo' }));
						},
						{ undoableFolders: 'sort' }
					);
					await finishMove(2);

					expect(move).toHaveBeenCalledTimes(2);
				});

				it('keeps the presses that wait in a folder when another folder is sorted', async () => {
					const { move, finishMove } = await pressTwiceThen(
						async () => {
							await fireEvent.click(button('Pop'));
							await openSort();
							await fireEvent.click(screen.getByRole('menuitem', { name: 'Shuffle' }));
						},
						{ folders: [{ id: 'pop', name: 'Pop', children: [] }] }
					);
					await finishMove(2);

					expect(move).toHaveBeenCalledTimes(2);
				});
			});

			it('drops the presses that wait when the library closes', async () => {
				const { move, entryIds, finishMove, unmount } = renderWithSlowMoves();
				await select(2);

				await altArrow(await songRow(2), 'ArrowDown');
				await altArrow(await songRow(2), 'ArrowDown');
				unmount();
				await finishMove(1);
				await pause();

				expect(move).toHaveBeenCalledOnce();
				expect(entryIds).toHaveBeenCalledOnce();
			});
		});

		it('says so when the list changed meanwhile', async () => {
			renderLibrary({
				total: 10,
				first: [],
				move: vi.fn<LibraryHost['move']>().mockRejectedValue({ kind: 'listChanged' })
			});
			await select(3);

			await altArrow(await songRow(3), 'ArrowUp');

			await vi.waitFor(() =>
				expect(messages()).toHaveTextContent('The list changed while you did that. Try again.')
			);
		});

		it('scrolls up to the song that moved up when it was out of view', async () => {
			renderLibrary({ total: 100, first: [] });
			await scrollTo(10 * ROW_HEIGHT);
			await select(10);

			await altArrow(await songRow(10), 'ArrowUp');

			await vi.waitFor(() => expect(list().scrollTop).toBe(9 * ROW_HEIGHT));
		});

		it('scrolls down to the song that moved down when it was at the bottom of the view', async () => {
			renderLibrary({ total: 100, first: [] });
			const lastInView = LIST_HEIGHT / ROW_HEIGHT - 1;
			await select(lastInView);

			await altArrow(await songRow(lastInView), 'ArrowDown');

			await vi.waitFor(() =>
				expect(list().scrollTop).toBe((lastInView + 2) * ROW_HEIGHT - LIST_HEIGHT)
			);
		});

		it('leaves the scroll alone when the song stays in view', async () => {
			renderLibrary({ total: 100, first: [] });
			await select(3);

			await altArrow(await songRow(3), 'ArrowDown');

			await vi.waitFor(() => expect(list().scrollTop).toBe(0));
		});

		describe('when the list changes after the first move', () => {
			function renderWithListChange(change: (list: number[]) => void) {
				const list = Array.from({ length: 100 }, (_, index) => index + 1);
				let moves = 0;
				const move = vi.fn<LibraryHost['move']>(async () => {
					if (++moves === 1) change(list);
					return null;
				});
				const entryIds = vi.fn<LibraryHost['entryIds']>(async (_folderId, _text, offset, count) =>
					list.slice(offset, offset + count)
				);
				return renderLibrary({ total: 100, first: [], move, entryIds });
			}

			it('moves the next block one place from where it is now, after songs came in above it', async () => {
				const { host } = renderWithListChange((list) =>
					list.unshift(...Array.from({ length: 20 }, (_, index) => 1_000 + index))
				);
				await select(3, 6);

				await altArrow(await songRow(3), 'ArrowDown');

				await vi.waitFor(() => expect(host.move).toHaveBeenCalledTimes(2));
				expect(host.move).toHaveBeenNthCalledWith(1, 'all-media', [4], 5);
				expect(host.move).toHaveBeenNthCalledWith(2, 'all-media', [7], 28);
			});

			it('moves the next block one place from where it is now, after the list was sorted', async () => {
				const { host } = renderWithListChange((list) => list.reverse());
				await select(3, 6);

				await altArrow(await songRow(3), 'ArrowDown');

				await vi.waitFor(() => expect(host.move).toHaveBeenCalledTimes(2));
				expect(host.move).toHaveBeenNthCalledWith(2, 'all-media', [7], 95);
			});

			it('leaves a block where it is when its songs are no longer next to each other', async () => {
				const { host } = renderWithListChange((list) => list.splice(7, 0, 999));
				await select(2, 6, 7);

				await altArrow(await songRow(2), 'ArrowUp');

				await vi.waitFor(() => expect(host.entryIds).toHaveBeenCalledTimes(2));
				await tick();
				expect(host.move).toHaveBeenCalledExactlyOnceWith('all-media', [3], 1);
			});

			it('leaves a block where it is when one of its songs left the list', async () => {
				const { host } = renderWithListChange((list) => list.splice(7, 1));
				await select(2, 6, 7);

				await altArrow(await songRow(2), 'ArrowUp');

				await vi.waitFor(() => expect(host.entryIds).toHaveBeenCalledTimes(2));
				await tick();
				expect(host.move).toHaveBeenCalledExactlyOnceWith('all-media', [3], 1);
			});

			it('leaves a block where it is when the song it would pass is selected too', async () => {
				const { host } = renderWithListChange((list) => list.splice(6, 1));
				await select(3, 5, 7);

				await altArrow(await songRow(3), 'ArrowDown');

				await vi.waitFor(() => expect(host.entryIds).toHaveBeenCalledTimes(3));
				await vi.waitFor(() => expect(host.move).toHaveBeenCalledTimes(2));
				expect(host.move).toHaveBeenNthCalledWith(1, 'all-media', [4], 5);
				expect(host.move).toHaveBeenNthCalledWith(2, 'all-media', [8], 8);
			});

			it('stops when the list can not be read again, and says so', async () => {
				const move = vi.fn<LibraryHost['move']>(async () => null);
				const entryIds = vi
					.fn<LibraryHost['entryIds']>()
					.mockResolvedValueOnce(Array.from({ length: 100 }, (_, index) => index + 1))
					.mockRejectedValue({ kind: 'listChanged' });
				renderLibrary({ total: 100, first: [], move, entryIds });
				await select(3, 6);

				await altArrow(await songRow(3), 'ArrowDown');

				await vi.waitFor(() =>
					expect(messages()).toHaveTextContent('The list changed while you did that. Try again.')
				);
				expect(move).toHaveBeenCalledExactlyOnceWith('all-media', [4], 5);
			});
		});

		it('puts the focus on the row where the first song that moved up went', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await select(0, 4, 7);

			await altArrow(await songRow(0), 'ArrowUp');

			await vi.waitFor(() => expect(host.move).toHaveBeenCalledTimes(2));
			await vi.waitFor(() =>
				expect(document.querySelector('li[data-index="3"] button')).toHaveFocus()
			);
		});

		it('puts the focus on the row where the song went', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await select(3);

			await altArrow(await songRow(3), 'ArrowUp');

			await vi.waitFor(() => expect(host.move).toHaveBeenCalledOnce());
			await vi.waitFor(() =>
				expect(document.querySelector('li[data-index="2"] button')).toHaveFocus()
			);
		});
	});

	describe('the keys while the window is in focus', () => {
		/** The keys that work on the selection or the sort, with what each one would do to 10 songs of which the fourth is selected and the sort can be undone. */
		const KEYS = [
			['Escape', { key: 'Escape' }],
			['Ctrl+A', { key: 'a', ctrlKey: true }],
			['Ctrl+Z', { key: 'z', ctrlKey: true }],
			['Alt+Up', { key: 'ArrowUp', altKey: true }],
			['Alt+Down', { key: 'ArrowDown', altKey: true }],
			['Down', { key: 'ArrowDown' }],
			['Shift+Up', { key: 'ArrowUp', shiftKey: true }]
		] as const;
		const songRow = (index: number) => screen.findByRole('button', { name: `Song ${index}` });
		const selectedRows = () => screen.queryAllByRole('button', { pressed: true });
		const selectedTitles = () => selectedRows().map((selected) => selected.textContent!.trim());

		async function renderWithSelection(options: RenderOptions = {}) {
			const view = renderLibrary({ total: 10, first: [], canUndoSort: true, ...options });
			await fireEvent.click(await songRow(3));
			return view;
		}

		async function expectUntouched(host: LibraryHost) {
			await tick();
			expect(selectedTitles()).toEqual(['Song 3']);
			expect(host.move).not.toHaveBeenCalled();
			expect(host.undoSort).not.toHaveBeenCalled();
		}

		// A press on a plain part of the window, such as its title bar, leaves the focus on the body.
		it('clears the selection on Escape when nothing in the window has the focus', async () => {
			await renderWithSelection();

			await fireEvent.keyDown(document.body, { key: 'Escape' });

			expect(selectedRows()).toHaveLength(0);
		});

		it('selects everything on Ctrl+A when nothing in the window has the focus', async () => {
			await renderWithSelection();

			const allowed = await fireEvent.keyDown(document.body, { key: 'a', ctrlKey: true });

			await vi.waitFor(() => expect(selectedRows()).toHaveLength(10));
			expect(allowed).toBe(false);
		});

		it.each([
			['ArrowUp', 2],
			['ArrowDown', 5]
		])(
			'moves the selected song once on Alt and %s when nothing in the window has the focus',
			async (key, line) => {
				const { host } = await renderWithSelection();

				await fireEvent.keyDown(document.body, { key, altKey: true });

				await vi.waitFor(() => expect(host.move).toHaveBeenCalled());
				expect(host.move).toHaveBeenCalledExactlyOnceWith('all-media', [4], line);
			}
		);

		it('works from a button of the window too', async () => {
			await renderWithSelection();

			await fireEvent.keyDown(button('Add files'), { key: 'Escape' });

			expect(selectedRows()).toHaveLength(0);
		});

		it.each(KEYS)('leaves %s alone while another window is in focus', async (_name, key) => {
			const { host, rerender } = await renderWithSelection();
			await rerender({ inFocus: false });

			expect(await fireEvent.keyDown(document.body, key)).toBe(true);

			await expectUntouched(host);
		});

		it.each(KEYS)('leaves %s to the search box', async (_name, key) => {
			const { host } = await renderWithSelection();

			expect(await fireEvent.keyDown(screen.getByRole('searchbox'), key)).toBe(true);

			await expectUntouched(host);
		});

		describe('with a folder open', () => {
			const withFolder = () =>
				renderWithSelection({
					folders: [{ id: 'pop', name: 'Pop', children: [] }],
					startFolderId: 'pop'
				});

			it.each(KEYS)('leaves %s to the "Search in" list', async (_name, key) => {
				const { host } = await withFolder();

				expect(await fireEvent.keyDown(screen.getByLabelText('Search in'), key)).toBe(true);

				await expectUntouched(host);
			});

			// WebKit scrolls the tree for Up and Down with one of these keys, unless the page stops it.
			it.each([
				['Shift+Up', { key: 'ArrowUp', shiftKey: true }, 'stopped'],
				['Ctrl+Up', { key: 'ArrowUp', ctrlKey: true }, 'stopped'],
				['Cmd+Down', { key: 'ArrowDown', metaKey: true }, 'stopped'],
				['Alt+Up', { key: 'ArrowUp', altKey: true }, 'stopped'],
				['Alt+Down', { key: 'ArrowDown', altKey: true }, 'stopped'],
				['Shift+Left', { key: 'ArrowLeft', shiftKey: true }, 'stopped'],
				['Ctrl+Right', { key: 'ArrowRight', ctrlKey: true }, 'stopped'],
				['Alt+Left', { key: 'ArrowLeft', altKey: true }, 'stopped'],
				['Cmd+Right', { key: 'ArrowRight', metaKey: true }, 'stopped']
			])('does nothing with %s in the folder tree', async (_name, key, scroll) => {
				const { host } = await withFolder();

				expect(await fireEvent.keyDown(button('Pop'), key)).toBe(scroll !== 'stopped');

				await expectUntouched(host);
				expect(button('Pop')).toHaveAttribute('aria-current', 'true');
				expect(host.saveOpenFolder).not.toHaveBeenCalled();
			});

			it.each([
				['Down', { key: 'ArrowDown' }],
				['Up', { key: 'ArrowUp' }],
				['Left', { key: 'ArrowLeft' }],
				['Right', { key: 'ArrowRight' }]
			])('does nothing with %s on the "New folder" button', async (_name, key) => {
				const { host } = await withFolder();

				expect(await fireEvent.keyDown(button('New folder'), key)).toBe(true);

				await expectUntouched(host);
				expect(host.saveOpenFolder).not.toHaveBeenCalled();
			});

			it('still takes Escape, Ctrl+A and Ctrl+Z from the folder tree', async () => {
				const { host } = await withFolder();

				await fireEvent.keyDown(button('Pop'), { key: 'z', ctrlKey: true });
				expect(host.undoSort).toHaveBeenCalledOnce();
				await fireEvent.keyDown(button('Pop'), { key: 'a', ctrlKey: true });
				await vi.waitFor(() => expect(selectedRows()).toHaveLength(10));
				await fireEvent.keyDown(button('Pop'), { key: 'Escape' });
				expect(selectedRows()).toHaveLength(0);
			});
		});

		it.each(KEYS)('leaves %s to the open menu', async (_name, key) => {
			const { host } = await renderWithSelection();
			await fireEvent.click(button('Menu'));

			await fireEvent.keyDown(screen.getByRole('menuitem', { name: 'Select all' }), key);

			await expectUntouched(host);
		});

		it.each(KEYS)(
			'leaves %s alone while the menu is open without having the focus',
			async (_name, key) => {
				const { host } = await renderWithSelection();
				await fireEvent.click(button('Menu'));

				expect(await fireEvent.keyDown(document.body, key)).toBe(true);

				await expectUntouched(host);
			}
		);

		it.each(KEYS)('leaves %s to the question about removing', async (_name, key) => {
			const { host } = await renderWithSelection();
			await fireEvent.contextMenu(await songRow(3));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Remove from the library' }));

			await fireEvent.keyDown(button('Cancel'), key);

			await expectUntouched(host);
		});

		it.each(KEYS)(
			'leaves %s alone while a dialog is open that does not have the focus',
			async (_name, key) => {
				const { host } = await renderWithSelection();
				const dialog = document.createElement('div');
				dialog.setAttribute('aria-modal', 'true');
				document.body.append(dialog);

				try {
					expect(await fireEvent.keyDown(document.body, key)).toBe(true);
					await expectUntouched(host);
				} finally {
					dialog.remove();
				}
			}
		);

		it('undoes the sort on Ctrl+Z when nothing in the window has the focus', async () => {
			const { host } = await renderWithSelection();

			const allowed = await fireEvent.keyDown(document.body, { key: 'z', ctrlKey: true });

			expect(host.undoSort).toHaveBeenCalledOnce();
			expect(allowed).toBe(false);
		});

		it('undoes the sort on Cmd+Z from a button of the window', async () => {
			const { host } = await renderWithSelection();

			await fireEvent.keyDown(button('Add files'), { key: 'z', metaKey: true });

			expect(host.undoSort).toHaveBeenCalledOnce();
		});

		it('leaves Ctrl+Z alone when nothing in the window has the focus and there is nothing to undo', async () => {
			const { host } = await renderWithSelection({ canUndoSort: false });

			expect(await fireEvent.keyDown(document.body, { key: 'z', ctrlKey: true })).toBe(true);

			expect(host.undoSort).not.toHaveBeenCalled();
		});

		it.each([
			['Ctrl+Shift+Z', { shiftKey: true }],
			['Alt+Ctrl+Z', { altKey: true }]
		])('leaves %s alone when nothing in the window has the focus', async (_name, modifier) => {
			const { host } = await renderWithSelection();

			await fireEvent.keyDown(document.body, { key: 'z', ctrlKey: true, ...modifier });

			expect(host.undoSort).not.toHaveBeenCalled();
		});

		describe('the arrow keys when no song has the focus', () => {
			const arrow = (key: 'ArrowUp' | 'ArrowDown', modifiers: KeyboardEventInit = {}) =>
				fireEvent.keyDown(document.body, { key, ...modifiers });
			const expectSelected = (...indexes: number[]) =>
				vi.waitFor(() => expect(selectedTitles()).toEqual(indexes.map((index) => `Song ${index}`)));

			it.each([
				['ArrowDown', 4],
				['ArrowUp', 2]
			] as const)(
				'goes on from the song that was clicked on %s, selecting the song it lands on and giving it the focus',
				async (key, landed) => {
					await renderWithSelection();

					const allowed = await arrow(key);

					await expectSelected(landed);
					await vi.waitFor(async () => expect(await songRow(landed)).toHaveFocus());
					expect(allowed).toBe(false);
				}
			);

			it('goes on from the song that was clicked while it is no longer selected', async () => {
				await renderWithSelection();
				await fireEvent.click(await songRow(3), { ctrlKey: true });
				expect(selectedRows()).toHaveLength(0);

				await arrow('ArrowDown');

				await expectSelected(4);
			});

			it('goes on from the song that was clicked after Escape cleared the selection', async () => {
				await renderWithSelection();
				await fireEvent.keyDown(document.body, { key: 'Escape' });
				expect(selectedRows()).toHaveLength(0);

				await arrow('ArrowUp');

				await expectSelected(2);
			});

			it('goes on from the last song that was clicked, and not from what is selected', async () => {
				await renderWithSelection();
				await fireEvent.click(await songRow(6), { ctrlKey: true });
				await fireEvent.click(await songRow(6), { ctrlKey: true });
				expect(selectedTitles()).toEqual(['Song 3']);

				await arrow('ArrowDown');

				await expectSelected(7);
			});

			it('goes on from the song the focus was moved to with Ctrl and an arrow, which did not select it', async () => {
				await renderWithSelection();
				(await songRow(3)).focus();
				await fireEvent.keyDown(await songRow(3), { key: 'ArrowDown', ctrlKey: true });
				await vi.waitFor(async () => expect(await songRow(4)).toHaveFocus());
				expect(selectedTitles()).toEqual(['Song 3']);
				(document.activeElement as HTMLElement).blur();

				await arrow('ArrowDown');

				await expectSelected(5);
			});

			it('goes on from the song the arrow keys selected last', async () => {
				await renderWithSelection();
				(await songRow(3)).focus();
				await fireEvent.keyDown(await songRow(3), { key: 'ArrowDown' });
				await expectSelected(4);
				(document.activeElement as HTMLElement).blur();

				await arrow('ArrowDown');

				await expectSelected(5);
			});

			it('goes on from the song of a right click', async () => {
				await renderWithSelection();
				await fireEvent.contextMenu(await songRow(6));
				await fireEvent.keyDown(screen.getByRole('menu'), { key: 'Escape' });
				expect(selectedTitles()).toEqual(['Song 6']);

				await arrow('ArrowDown');

				await expectSelected(7);
			});

			it.each(['ArrowDown', 'ArrowUp'] as const)(
				'lands on the first song on %s when nothing is selected and no song was clicked',
				async (key) => {
					renderLibrary({ total: 10, first: [] });
					await songRow(0);

					await arrow(key);

					await expectSelected(0);
				}
			);

			it('extends a range with Shift from where the clicks started, going on from the last song clicked', async () => {
				renderLibrary({ total: 10, first: [] });
				await fireEvent.click(await songRow(2));
				await fireEvent.click(await songRow(5), { shiftKey: true });
				await expectSelected(2, 3, 4, 5);

				await arrow('ArrowDown', { shiftKey: true });

				await expectSelected(2, 3, 4, 5, 6);
			});

			it('starts a range with Shift at the song that was clicked', async () => {
				await renderWithSelection();

				await arrow('ArrowUp', { shiftKey: true });

				await expectSelected(2, 3);
			});

			it('leaves the selection alone on Ctrl and an arrow, and moves the focus to the next song', async () => {
				await renderWithSelection();

				await arrow('ArrowDown', { ctrlKey: true });

				await vi.waitFor(async () => expect(await songRow(4)).toHaveFocus());
				expect(selectedTitles()).toEqual(['Song 3']);
			});

			it('leaves the focus on the song that has it, and goes on from there', async () => {
				await renderWithSelection();
				const focused = await songRow(6);
				focused.focus();

				await fireEvent.keyDown(focused, { key: 'ArrowDown' });

				await expectSelected(7);
				await vi.waitFor(async () => expect(await songRow(7)).toHaveFocus());
			});

			it('scrolls the list to the next song when it is out of view, and gives it the focus', async () => {
				renderLibrary({ total: 100, first: [] });
				await fireEvent.click(await songRow(3));
				await scrollTo(30 * ROW_HEIGHT);

				await arrow('ArrowDown');

				await expectSelected(4);
				await vi.waitFor(() => expect(list().scrollTop).toBe(4 * ROW_HEIGHT));
				await vi.waitFor(async () => expect(await songRow(4)).toHaveFocus());
			});

			it('does nothing after the last song, and leaves the key alone', async () => {
				renderLibrary({ total: 10, first: [] });
				await fireEvent.click(await songRow(9));

				expect(await arrow('ArrowDown')).toBe(true);

				expect(selectedTitles()).toEqual(['Song 9']);
			});

			it('does nothing in an empty list, and leaves the key alone', async () => {
				renderLibrary({ total: 0, first: [] });

				expect(await arrow('ArrowDown')).toBe(true);
			});
		});

		describe('when the list changes under the song a range starts at', () => {
			let songs: LibraryItem[];
			let revision: number;
			const pressed = (count: number) =>
				vi.waitFor(() => expect(screen.getByText(new RegExp(`^${count} selected`))).toBeVisible());
			const move = (from: number, to: number) => {
				const rest = songs.filter((_, index) => index !== from);
				rest.splice(to, 0, songs[from]);
				return rest;
			};

			function renderChanging(total: number) {
				songs = Array.from({ length: total }, (_, index) => item(index));
				revision = 1;
				return renderLibrary({
					total,
					first: [],
					page: vi.fn<LibraryHost['page']>(async (_folderId, _text, offset) => ({
						items: songs.slice(offset, offset + 200),
						total: songs.length
					})),
					entryIds: vi.fn<LibraryHost['entryIds']>(async (_folderId, _text, offset, count) =>
						songs.slice(offset, offset + count).map((song) => song.entryId)
					)
				});
			}

			/** The host has `next` now, and the library says so. */
			async function changeTo(view: ReturnType<typeof renderChanging>, next: LibraryItem[]) {
				songs = next;
				await refreshList(view, ++revision);
			}

			it('starts a Shift+arrow range at the song that was clicked, also after a sort moved it', async () => {
				const view = renderChanging(100);
				await fireEvent.click(await songRow(5));
				await changeTo(view, move(5, 90));

				await fireEvent.keyDown(document.body, { key: 'ArrowDown', shiftKey: true });

				await pressed(2);
			});

			it('starts a Shift+arrow range at the song that was clicked, also after songs came in above it', async () => {
				const view = renderChanging(100);
				await fireEvent.click(await songRow(5));
				const newcomers = Array.from({ length: 10 }, (_, index) => item(1_000 + index));
				await changeTo(view, [...newcomers, ...songs]);

				await fireEvent.keyDown(document.body, { key: 'ArrowDown', shiftKey: true });

				await pressed(2);
			});

			it('starts a Shift-click range at the song that was clicked, also after a sort moved it', async () => {
				const view = renderChanging(100);
				await fireEvent.click(await songRow(5));
				await changeTo(view, move(5, 90));

				await fireEvent.click(await songRow(8), { shiftKey: true });

				await pressed(84);
			});

			it('starts a range at a song whose page the list no longer has, and finds it through the host', async () => {
				const view = renderChanging(1_000);
				await fireEvent.click(await songRow(0));
				await scrollTo(600 * ROW_HEIGHT);
				await changeTo(view, songs);

				await fireEvent.click(await songRow(600), { shiftKey: true });

				await pressed(601);
			});

			it('starts the range at the song last clicked when the song the range started at is gone', async () => {
				const view = renderChanging(10);
				await fireEvent.click(await songRow(2));
				await fireEvent.click(await songRow(5), { shiftKey: true });
				await vi.waitFor(() => expect(selectedRows()).toHaveLength(4));
				await changeTo(
					view,
					songs.filter((song) => song.title !== 'Song 2')
				);

				await fireEvent.keyDown(document.body, { key: 'ArrowDown', shiftKey: true });

				await vi.waitFor(() => expect(selectedTitles()).toEqual(['Song 5', 'Song 6']));
			});
		});

		describe('when the next song is on a page that is not there', () => {
			async function renderAfterRefresh(overrides: Partial<LibraryHost> = {}) {
				const view = renderLibrary({ total: 500, first: [], ...overrides });
				await scrollTo(195 * ROW_HEIGHT);
				await fireEvent.click(await songRow(199));
				await scrollTo(0);
				await refreshList(view, 2);
				return view;
			}

			it('loads the page, scrolls to the next song, selects it and gives it the focus', async () => {
				const { host } = await renderAfterRefresh();
				vi.mocked(host.page).mockClear();

				const allowed = await fireEvent.keyDown(document.body, { key: 'ArrowDown' });

				await vi.waitFor(() => expect(selectedTitles()).toEqual(['Song 200']));
				await vi.waitFor(async () => expect(await songRow(200)).toHaveFocus());
				expect(host.page).toHaveBeenCalledWith('all-media', '', 200);
				expect(list().scrollTop).toBeGreaterThan(0);
				expect(allowed).toBe(false);
			});

			it('leaves what the user clicked meanwhile', async () => {
				let holding = false;
				let letThrough: () => void = () => {};
				const page = vi.fn<LibraryHost['page']>(async (_folderId, _text, offset) => {
					if (holding && offset >= 200)
						await new Promise<void>((resolve) => (letThrough = resolve));
					return pageAt(offset, 500, []);
				});
				await renderAfterRefresh({ page });
				holding = true;

				await fireEvent.keyDown(document.body, { key: 'ArrowDown' });
				await fireEvent.click(await songRow(195));
				letThrough();
				await new Promise((resolve) => setTimeout(resolve, 50));

				expect(selectedTitles()).toEqual(['Song 195']);
			});

			it('does nothing, and leaves the selection, when the page does not come', async () => {
				const page = vi.fn<LibraryHost['page']>(async (_folderId, _text, offset) => {
					if (offset >= 200 && page.mock.calls.length > 3) throw new Error('no page');
					return pageAt(offset, 500, []);
				});
				await renderAfterRefresh({ page });

				await fireEvent.keyDown(document.body, { key: 'ArrowDown' });
				await new Promise((resolve) => setTimeout(resolve, 50));

				expect(screen.getByText(/^1 selected/)).toBeVisible();
			});
		});

		describe('when the song the arrow keys go on from is not in the pages that are there', () => {
			async function renderAwayFromSong() {
				const view = renderLibrary({ total: 2_000, first: [] });
				await scrollTo(145 * ROW_HEIGHT);
				await fireEvent.click(await songRow(150));
				await scrollTo(1_500 * ROW_HEIGHT);
				await refreshList(view, 2);
				return view;
			}

			it('goes on from it, which the host finds, scrolling to the next song, selecting it and giving it the focus', async () => {
				await renderAwayFromSong();

				await fireEvent.keyDown(document.body, { key: 'ArrowDown' });

				await vi.waitFor(() => expect(selectedTitles()).toEqual(['Song 151']));
				await vi.waitFor(async () => expect(await songRow(151)).toHaveFocus());
				expect(list().scrollTop).toBeLessThan(200 * ROW_HEIGHT);
			});

			it('starts a Shift range at it', async () => {
				await renderAwayFromSong();

				await fireEvent.keyDown(document.body, { key: 'ArrowDown', shiftKey: true });

				await vi.waitFor(() => expect(screen.getByText(/^2 selected/)).toBeVisible());
				await vi.waitFor(() => expect(selectedTitles()).toEqual(['Song 150', 'Song 151']));
			});

			it('lands on the first song when it is no longer in the list', async () => {
				const view = renderLibrary({ total: 10, first: [] });
				await fireEvent.click(await songRow(5));
				const without = vi.mocked(view.host.page);
				without.mockImplementation(async () => ({
					items: [0, 1, 2, 3, 4, 6, 7, 8, 9].map((index) => item(index)),
					total: 9
				}));
				await refreshList(view, 2);

				await fireEvent.keyDown(document.body, { key: 'ArrowDown' });

				await vi.waitFor(() => expect(selectedTitles()).toEqual(['Song 0']));
			});

			it('does nothing, and keeps the selection, when the host can not say where it is', async () => {
				vi.spyOn(console, 'warn').mockImplementation(() => {});
				const view = await renderAwayFromSong();
				vi.mocked(view.host.entryIds).mockRejectedValue(new Error('no list'));

				await fireEvent.keyDown(document.body, { key: 'ArrowDown' });
				await pause(50);

				expect(screen.getByText(/^1 selected/)).toBeVisible();
				expect(list().scrollTop).toBe(1_500 * ROW_HEIGHT);
			});
		});

		describe('while a move waits for the page of the next song', () => {
			/** Song 199 is selected and the pages hold songs 0 to 199. The key is pressed and the host holds the next page back. */
			async function renderWaiting() {
				let holding = false;
				let letThrough: () => void = () => {};
				const page = vi.fn<LibraryHost['page']>(async (_folderId, _text, offset) => {
					if (holding && offset >= 200)
						await new Promise<void>((resolve) => (letThrough = resolve));
					return pageAt(offset, 500, []);
				});
				const view = renderLibrary({ total: 500, first: [], page });
				await scrollTo(195 * ROW_HEIGHT);
				await fireEvent.click(await songRow(199));
				await scrollTo(0);
				await refreshList(view, 2);
				holding = true;
				await fireEvent.keyDown(document.body, { key: 'ArrowDown' });
				return { view, answer: () => letThrough() };
			}

			it('gives up when the user right clicks a song that is selected already', async () => {
				const { answer } = await renderWaiting();

				await fireEvent.contextMenu(await songRow(199));
				answer();
				await pause(50);

				expect(selectedTitles()).toEqual(['Song 199']);
			});

			it('gives up when the user presses a song, which can start a drag', async () => {
				const { answer } = await renderWaiting();

				await fireEvent.pointerDown(await songRow(199));
				answer();
				await pause(50);

				expect(selectedTitles()).toEqual(['Song 199']);
			});

			it('gives up when the user moves the focus with Ctrl and an arrow, and leaves the focus where it went', async () => {
				const { answer } = await renderWaiting();
				const focused = await songRow(190);
				focused.focus();

				await fireEvent.keyDown(focused, { key: 'ArrowDown', ctrlKey: true });
				await vi.waitFor(async () => expect(await songRow(191)).toHaveFocus());
				answer();
				await pause(50);

				expect(await songRow(191)).toHaveFocus();
				expect(selectedTitles()).toEqual(['Song 199']);
			});
		});

		describe('when the song a range starts at is looked up again', () => {
			let songs: LibraryItem[];

			function renderLong(total: number) {
				songs = Array.from({ length: total }, (_, index) => item(index));
				return renderLibrary({
					total,
					first: [],
					page: vi.fn<LibraryHost['page']>(async (_folderId, _text, offset) => ({
						items: songs.slice(offset, offset + 200),
						total: songs.length
					})),
					entryIds: vi.fn<LibraryHost['entryIds']>(async (_folderId, _text, offset, count) =>
						songs.slice(offset, offset + count).map((song) => song.entryId)
					)
				});
			}

			/** The anchor is Song 0 and its page is gone, so the host has to say where it is. */
			async function renderWithAnchorOutOfPages() {
				const view = renderLong(1_000);
				await fireEvent.click(await songRow(0));
				await scrollTo(600 * ROW_HEIGHT);
				await refreshList(view, 2);
				return view;
			}

			it('keeps the song it fell back to as the start of the next range', async () => {
				const view = renderLong(10);
				await fireEvent.click(await songRow(2));
				await fireEvent.click(await songRow(5), { shiftKey: true });
				await vi.waitFor(() => expect(selectedRows()).toHaveLength(4));
				songs = songs.filter((song) => song.title !== 'Song 2');
				await refreshList(view, 2);

				await fireEvent.keyDown(document.body, { key: 'ArrowDown', shiftKey: true });
				await vi.waitFor(() => expect(selectedTitles()).toEqual(['Song 5', 'Song 6']));
				await fireEvent.keyDown(document.body, { key: 'ArrowDown', shiftKey: true });

				await vi.waitFor(() => expect(selectedTitles()).toEqual(['Song 5', 'Song 6', 'Song 7']));
			});

			it('keeps the selection when the host can not give the list, and says so', async () => {
				vi.spyOn(console, 'warn').mockImplementation(() => {});
				const view = await renderWithAnchorOutOfPages();
				vi.mocked(view.host.entryIds).mockRejectedValue(new Error('no list'));

				await fireEvent.click(await songRow(600), { shiftKey: true });

				await vi.waitFor(() => expect(messages()).toHaveTextContent("Couldn't select the songs."));
				await scrollTo(0);
				await vi.waitFor(() => expect(selectedTitles()).toEqual(['Song 0']));
			});

			it('ends the range at the song that was clicked, also when the list changed while the host answered', async () => {
				const view = await renderWithAnchorOutOfPages();
				const newcomers = Array.from({ length: 10 }, (_, index) => item(2_000 + index));
				vi.mocked(view.host.entryIds).mockImplementation(async (_folderId, _text, offset, count) =>
					[...newcomers, ...songs].slice(offset, offset + count).map((song) => song.entryId)
				);

				await fireEvent.click(await songRow(600), { shiftKey: true });

				await vi.waitFor(() => expect(screen.getByText(/^601 selected/)).toBeVisible());
			});
		});
	});

	describe('moving songs by dragging', () => {
		/** The pointer drag the list asked interact.js for, driven by hand. */
		function drag() {
			const { listeners } = songDrag();
			const interaction = { stop: vi.fn() };
			return {
				interaction,
				start: (at: Position) => listeners.start({ clientX0: at.x, clientY0: at.y, interaction }),
				move: (at: Position, keys: Partial<typeof NO_KEYS> = {}) =>
					listeners.move({ client: at, interaction, ...NO_KEYS, ...keys }),
				end: (at: Position, keys: Partial<typeof NO_KEYS> = {}) =>
					listeners.end({ client: at, interaction, ...NO_KEYS, ...keys })
			};
		}
		const NO_KEYS = { shiftKey: false, ctrlKey: false, altKey: false };
		const onRow = (index: number, scrolled = 0): Position => ({
			x: LIST_LEFT + 20,
			y: LIST_TOP + index * ROW_HEIGHT + 10 - scrolled
		});

		beforeEach(() => {
			interactable.styleCursor.mockReturnValue(interactable);
			interactable.draggable.mockReturnValue(interactable);
		});

		it('asks interact.js for a drag by the song rows', async () => {
			renderLibrary();
			await row(/Help!/);

			expect(songDrag().allowFrom).toBe('[data-song-row]');
		});

		it('moves the row that is dragged to the line where it is let go', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');
			const pointer = drag();

			pointer.start(onRow(1));
			pointer.move(onRow(5));
			pointer.end(atLine(6));

			expect(host.move).toHaveBeenCalledExactlyOnceWith('all-media', [2], 6);
		});

		it('drops the presses of Alt+Up and Down that wait for a move, when songs are dropped at a line', async () => {
			const { move, entryIds, finishMove } = renderWithSlowMoves();
			const press = async () => {
				await fireEvent.keyDown(await screen.findByRole('button', { name: /Song 2/ }), {
					key: 'ArrowDown',
					altKey: true
				});
				await pause();
			};
			await fireEvent.click(await screen.findByRole('button', { name: /Song 2/ }));
			await press();
			await press();
			const pointer = drag();

			pointer.start(onRow(7));
			pointer.move(onRow(8));
			pointer.end(atLine(9));
			await finishMove(1);
			await finishMove(2);

			expect(move).toHaveBeenCalledTimes(2);
			expect(entryIds).toHaveBeenCalledOnce();
		});

		it('selects the row it drags when that row was not selected', async () => {
			renderLibrary({ total: 10, first: [] });
			await fireEvent.click(await screen.findByRole('button', { name: /Song 0/ }));
			const pointer = drag();

			pointer.start(onRow(3));
			pointer.move(onRow(5));

			await vi.waitFor(() =>
				expect(screen.getByRole('button', { name: /Song 3/ })).toHaveAttribute(
					'aria-pressed',
					'true'
				)
			);
			expect(screen.getAllByRole('button', { pressed: true })).toHaveLength(1);
			pointer.end(onRow(5));
		});

		it('lets the arrow keys go on from the song the drag started on, when no song has the focus', async () => {
			renderLibrary({ total: 10, first: [] });
			await fireEvent.click(await screen.findByRole('button', { name: /Song 0/ }));
			const pointer = drag();
			pointer.start(onRow(3));
			pointer.move(onRow(4));
			pointer.end(onRow(3));

			await fireEvent.keyDown(document.body, { key: 'ArrowDown' });

			await vi.waitFor(() =>
				expect(screen.getByRole('button', { name: /Song 4/ })).toHaveAttribute(
					'aria-pressed',
					'true'
				)
			);
			expect(screen.getAllByRole('button', { pressed: true })).toHaveLength(1);
		});

		it('moves every selected row together when one of them is dragged', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await fireEvent.click(await screen.findByRole('button', { name: /Song 1/ }));
			await fireEvent.click(screen.getByRole('button', { name: /Song 6/ }), { ctrlKey: true });
			const pointer = drag();

			pointer.start(onRow(6));
			pointer.move(onRow(8));
			pointer.end(atLine(9));

			expect(host.move).toHaveBeenCalledOnce();
			const [, entryIds, line] = vi.mocked(host.move).mock.calls[0];
			expect([...entryIds].sort()).toEqual([2, 7]);
			expect(line).toBe(9);
		});

		it('shows the line of the drop, as it does for files, until the pointer is let go', async () => {
			renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');
			const pointer = drag();

			pointer.start(onRow(1));
			pointer.move(atLine(4));

			await vi.waitFor(() => expect(dropLine()).toHaveStyle({ top: `${4 * ROW_HEIGHT}px` }));
			expect(dropLine()).toHaveClass('bg-secondary-500');
			pointer.end(atLine(4));
			await vi.waitFor(() => expect(dropLine()).toBeNull());
		});

		it('draws no outline around the list, which is for files', async () => {
			renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');
			const pointer = drag();

			pointer.start(onRow(1));
			pointer.move({ x: 2, y: 2 });

			expect(list()).not.toHaveClass('ring-2');
			pointer.end({ x: 2, y: 2 });
		});

		it('dims the rows that are dragged, and no others', async () => {
			renderLibrary({ total: 10, first: [] });
			await fireEvent.click(await screen.findByRole('button', { name: /Song 1/ }));
			const pointer = drag();

			pointer.start(onRow(1));
			pointer.move(onRow(3));

			await vi.waitFor(() =>
				expect(
					screen.getByRole('button', { name: /Song 1/ }).querySelector('.opacity-50')
				).not.toBeNull()
			);
			expect(
				screen.getByRole('button', { name: /Song 2/ }).querySelector('.opacity-50')
			).toBeNull();
			pointer.end(onRow(3));
		});

		it('moves nothing when the row is let go where it was', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');
			const pointer = drag();

			pointer.start(onRow(3));
			pointer.move(atLine(4));
			pointer.end(atLine(4));
			pointer.start(onRow(3));
			pointer.move(atLine(3));
			pointer.end(atLine(3));

			expect(host.move).not.toHaveBeenCalled();
		});

		it('moves nothing when it is let go outside the list', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');
			document.elementFromPoint = vi.fn(() => document.body);
			const pointer = drag();

			pointer.start(onRow(1));
			pointer.move({ x: 900, y: 900 });
			pointer.end({ x: 900, y: 900 });

			expect(host.move).not.toHaveBeenCalled();
		});

		it('moves nothing in the Library while there is search text', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');
			await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'song' } });
			const pointer = drag();

			pointer.start(onRow(1));
			pointer.move(onRow(5));
			await tick();
			expect(dropLine()).toBeNull();
			pointer.end(atLine(6));

			expect(host.move).not.toHaveBeenCalled();
		});

		describe('to the other windows of the app', () => {
			const plain = { shift: false, copy: false };

			/** What the host does with the songs. */
			const outgoing = () => ({
				move: vi.fn(),
				drop: vi.fn(async (): Promise<unknown> => undefined),
				cancel: vi.fn()
			});

			async function dragOut() {
				const songs = outgoing();
				const view = renderLibrary({
					total: 10,
					first: [],
					dragSongs: vi.fn<LibraryHost['dragSongs']>(() => songs)
				});
				await screen.findByText('Song 0');
				return { ...view, songs, pointer: drag() };
			}

			it('tells the host where the selected songs are, and where they are let go', async () => {
				const { host, songs, pointer } = await dragOut();
				await fireEvent.click(await screen.findByRole('button', { name: /Song 4/ }));
				await fireEvent.click(await screen.findByRole('button', { name: /Song 2/ }), {
					ctrlKey: true
				});

				pointer.start(onRow(2));
				pointer.move({ x: 900, y: 20 }, { shiftKey: true });
				pointer.end({ x: 910, y: 25 }, { ctrlKey: true });

				expect(host.dragSongs).toHaveBeenCalledExactlyOnceWith('all-media', [5, 3]);
				expect(songs.move).toHaveBeenCalledExactlyOnceWith({
					x: 900,
					y: 20,
					shift: true,
					copy: false
				});
				expect(songs.drop).toHaveBeenCalledExactlyOnceWith({
					x: 910,
					y: 25,
					shift: false,
					copy: true
				});
				expect(host.move).not.toHaveBeenCalled();
			});

			it('takes the songs that a search found too', async () => {
				const { host, songs, pointer } = await dragOut();
				await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'song' } });

				pointer.start(onRow(1));
				pointer.move({ x: 900, y: 20 });
				pointer.end({ x: 900, y: 20 });

				expect(host.dragSongs).toHaveBeenCalledExactlyOnceWith('all-media', [2]);
				expect(songs.drop).toHaveBeenCalledExactlyOnceWith({ x: 900, y: 20, ...plain });
			});

			it('tells the host that the drag is cancelled, with Escape or as the window goes', async () => {
				const { songs, pointer, unmount } = await dragOut();
				pointer.start(onRow(1));
				pointer.move(onRow(5));
				window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
				expect(songs.cancel).toHaveBeenCalledOnce();

				pointer.start(onRow(1));
				pointer.move(onRow(5));
				unmount();

				expect(songs.cancel).toHaveBeenCalledTimes(2);
				expect(songs.drop).not.toHaveBeenCalled();
			});

			it('says so when the songs can not be read', async () => {
				vi.spyOn(console, 'warn').mockImplementation(() => {});
				const { songs, pointer } = await dragOut();
				songs.drop.mockRejectedValue({ kind: 'db', message: 'disk I/O error' });

				pointer.start(onRow(1));
				pointer.move({ x: 900, y: 20 });
				pointer.end({ x: 900, y: 20 });

				await vi.waitFor(() =>
					expect(showToast).toHaveBeenCalledExactlyOnceWith({
						kind: 'error',
						text: "Couldn't read the songs that you dragged."
					})
				);
			});
		});

		it('does not start on a row that has not come in yet', async () => {
			const { host } = renderLibrary({
				total: 1_000,
				first: [],
				page: vi.fn<LibraryHost['page']>((_folderId, _text, offset) =>
					offset === 0 ? Promise.resolve(pageAt(0, 1_000)) : new Promise(() => {})
				)
			});
			await screen.findByText('Song 0');
			await scrollTo(450 * ROW_HEIGHT);
			const pointer = drag();

			pointer.start(onRow(450, 450 * ROW_HEIGHT));
			pointer.move(onRow(452, 450 * ROW_HEIGHT));

			expect(pointer.interaction.stop).toHaveBeenCalled();
			expect(host.move).not.toHaveBeenCalled();
		});

		it('moves nothing when the user cancels with Escape', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');
			const pointer = drag();

			pointer.start(onRow(1));
			pointer.move(onRow(5));
			window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
			pointer.end(atLine(6));

			expect(host.move).not.toHaveBeenCalled();
			expect(await screen.findByRole('button', { name: 'Song 1' })).toHaveAttribute(
				'aria-pressed',
				'true'
			);
			await vi.waitFor(() => expect(dropLine()).toBeNull());
		});

		describe('the keys while songs are dragged', () => {
			const KEYS = [
				['Ctrl+A', { key: 'a', ctrlKey: true }],
				['Ctrl+Z', { key: 'z', ctrlKey: true }],
				['Down', { key: 'ArrowDown' }],
				['Shift+Up', { key: 'ArrowUp', shiftKey: true }],
				['Alt+Down', { key: 'ArrowDown', altKey: true }],
				['Page Up', { key: 'PageUp' }],
				['Page Down', { key: 'PageDown' }],
				['Home', { key: 'Home' }],
				['End', { key: 'End' }],
				['Space', { key: ' ' }]
			] as const;
			const SCROLL_KEYS = ['ArrowDown', 'ArrowUp', 'PageUp', 'PageDown', 'Home', 'End', ' '];
			const pressedNames = () =>
				screen
					.queryAllByRole('button', { pressed: true })
					.map((pressed) => pressed.textContent!.trim());

			/** Song 3 is dragged, and the pointer is over song 5. */
			async function startDrag() {
				const view = renderLibrary({ total: 10, first: [], canUndoSort: true });
				await screen.findByText('Song 0');
				const pointer = drag();
				pointer.start(onRow(3));
				pointer.move(onRow(5));
				return { ...view, pointer };
			}

			it.each(KEYS)('leaves %s alone until the drop', async (_name, key) => {
				const { host, pointer } = await startDrag();

				await fireEvent.keyDown(document.body, key);

				await tick();
				expect(pressedNames()).toEqual(['Song 3']);
				expect(host.move).not.toHaveBeenCalled();
				expect(host.undoSort).not.toHaveBeenCalled();
				pointer.end(atLine(3));
			});

			it('leaves the arrow keys of a song that has the focus alone too', async () => {
				const { host, pointer } = await startDrag();
				const focused = await screen.findByRole('button', { name: 'Song 3' });
				focused.focus();

				await fireEvent.keyDown(focused, { key: 'ArrowDown' });

				await tick();
				expect(pressedNames()).toEqual(['Song 3']);
				expect(focused).toHaveFocus();
				expect(host.move).not.toHaveBeenCalled();
				pointer.end(atLine(3));
			});

			it.each(SCROLL_KEYS)(
				'keeps %j from scrolling the list under the dragged songs',
				async (key) => {
					const { pointer } = await startDrag();

					expect(await fireEvent.keyDown(document.body, { key })).toBe(false);
					pointer.end(atLine(3));
				}
			);

			it.each([
				['Ctrl+A', { key: 'a', ctrlKey: true }],
				['Cmd+A', { key: 'a', metaKey: true }]
			] as const)('keeps %s from selecting the text of the page', async (_name, key) => {
				const { pointer } = await startDrag();

				expect(await fireEvent.keyDown(document.body, key)).toBe(false);
				pointer.end(atLine(3));
			});

			it('keeps the arrow keys with Alt from scrolling the list too, and leaves Tab alone', async () => {
				const { pointer } = await startDrag();

				expect(await fireEvent.keyDown(document.body, { key: 'ArrowDown', altKey: true })).toBe(
					false
				);
				expect(await fireEvent.keyDown(document.body, { key: 'Tab' })).toBe(true);
				pointer.end(atLine(3));
			});

			it.each(SCROLL_KEYS.slice(2))('leaves %j alone when no songs are dragged', async (key) => {
				renderLibrary({ total: 10, first: [], canUndoSort: true });
				await screen.findByText('Song 0');

				expect(await fireEvent.keyDown(document.body, { key })).toBe(true);
			});

			it('takes the keys again right after the drop', async () => {
				const { pointer } = await startDrag();
				pointer.end(atLine(3));

				await fireEvent.keyDown(document.body, { key: 'a', ctrlKey: true });

				await vi.waitFor(() => expect(pressedNames()).toHaveLength(10));
			});

			it('takes the keys again right after Escape cancelled the drag', async () => {
				const { host, pointer } = await startDrag();
				window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
				pointer.end(atLine(8));

				await fireEvent.keyDown(document.body, { key: 'a', ctrlKey: true });

				await vi.waitFor(() => expect(pressedNames()).toHaveLength(10));
				expect(host.move).not.toHaveBeenCalled();
			});

			it('moves the songs that were selected when the drag started, also when the selection changed meanwhile', async () => {
				const { host, pointer } = await startDrag();

				await fireEvent.click(await screen.findByRole('button', { name: 'Song 6' }));
				pointer.end(atLine(8));

				expect(host.move).toHaveBeenCalledExactlyOnceWith('all-media', [4], 8);
			});
		});

		it('does not take the click that follows a drag for a click on a row', async () => {
			renderLibrary({ total: 10, first: [] });
			await fireEvent.click(await screen.findByRole('button', { name: /Song 1/ }));
			await fireEvent.click(screen.getByRole('button', { name: /Song 6/ }), { ctrlKey: true });
			const pointer = drag();

			pointer.start(onRow(6));
			pointer.move(onRow(8));
			pointer.end(atLine(9));
			await fireEvent.click(screen.getByRole('button', { name: /Song 6/ }));

			expect(screen.getAllByRole('button', { pressed: true })).toHaveLength(2);
			await new Promise((resolve) => setTimeout(resolve, 0));
			await fireEvent.click(screen.getByRole('button', { name: /Song 6/ }));
			expect(screen.getAllByRole('button', { pressed: true })).toHaveLength(1);
		});

		it('says why a move failed, and the line of the drop goes', async () => {
			renderLibrary({
				total: 10,
				first: [],
				move: vi.fn<LibraryHost['move']>().mockRejectedValue({ kind: 'listChanged' })
			});
			await screen.findByText('Song 0');
			const pointer = drag();

			pointer.start(onRow(1));
			pointer.move(onRow(5));
			pointer.end(atLine(6));

			await vi.waitFor(() =>
				expect(messages()).toHaveTextContent('The list changed while you did that. Try again.')
			);
			expect(dropLine()).toBeNull();
		});

		it('scrolls the list while the pointer is near its top or bottom edge, and the line follows', async () => {
			vi.useFakeTimers();
			try {
				renderLibrary({ total: 1_000, first: [] });
				await vi.advanceTimersByTimeAsync(0);
				await scrollTo(100 * ROW_HEIGHT);
				const pointer = drag();

				pointer.start(onRow(102, 100 * ROW_HEIGHT));
				pointer.move({ x: LIST_LEFT + 20, y: LIST_TOP + LIST_HEIGHT - 4 });
				await vi.advanceTimersByTimeAsync(100);
				expect(list().scrollTop).toBeGreaterThan(100 * ROW_HEIGHT);

				pointer.move({ x: LIST_LEFT + 20, y: LIST_TOP + 4 });
				const scrolled = list().scrollTop;
				await vi.advanceTimersByTimeAsync(100);
				expect(list().scrollTop).toBeLessThan(scrolled);

				pointer.move(atLine(5));
				const resting = list().scrollTop;
				await vi.advanceTimersByTimeAsync(100);
				expect(list().scrollTop).toBe(resting);
				pointer.end(atLine(5));
				await vi.advanceTimersByTimeAsync(100);
				expect(list().scrollTop).toBe(resting);
			} finally {
				vi.useRealTimers();
			}
		});
	});

	describe('nothing jumps with selecting, the menu and sorting', () => {
		it('keeps the same elements, in the same places, when rows are selected, a menu opens, "Undo" comes and a message shows', async () => {
			const view = renderLibrary();
			await row(/So What/);
			const structure = () => ({
				toolbar: screen.getByRole('searchbox').parentElement,
				list: list(),
				status: document.querySelector('[data-library-status]'),
				searchbox: screen.getByRole('searchbox'),
				menuButton: screen.getByRole('button', { name: 'Menu' }),
				rowSoWhat: screen.getByText('So What').closest('li')
			});
			const before = structure();
			const classesBefore = Object.values(before).map((element) => element?.className);

			await fireEvent.click(await row(/Help!/));
			await fireEvent.click(await row(/So What/), { ctrlKey: true });
			await fireEvent.contextMenu(await row(/So What/));
			await fireEvent.keyDown(screen.getByRole('menuitem', { name: 'Select all' }), {
				key: 'Escape'
			});
			await view.rerender({ undoSortFolderId: 'all-media' });
			await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'so' } });

			const after = structure();
			expect(Object.values(after)).toEqual(Object.values(before));
			expect(Object.values(after).map((element) => element?.className)).toEqual(classesBefore);
			expect(after.rowSoWhat).toHaveStyle({ top: `${ROW_HEIGHT}px` });
		});

		it('gives "Undo" and "Stop" a place of their own, which is there whether they show or not', async () => {
			const view = renderLibrary();
			await row(/Help!/);
			const slots = () =>
				Array.from(document.querySelector('[data-library-status]')!.children).map(
					(child) => child.className
				);
			const idle = slots();

			await view.rerender({ undoSortFolderId: 'all-media', imports: [importing()] });
			expect(button('Undo')).toBeInTheDocument();
			expect(button('Stop')).toBeInTheDocument();

			expect(slots()).toEqual(idle);
			expect(slots().filter((name) => name.includes('w-16'))).toHaveLength(2);
		});

		it('draws the selection with a ring inside the row, which takes no room', async () => {
			renderLibrary();
			const soWhatRow = await row(/So What/);
			const classesBefore = soWhatRow.className
				.split(' ')
				.filter((name) => /^(p|m|border|w|h)-/.test(name));

			await fireEvent.click(soWhatRow);

			expect(soWhatRow.className).toContain('ring-inset');
			expect(
				soWhatRow.className.split(' ').filter((name) => /^(p|m|border|w|h)-/.test(name))
			).toEqual(classesBefore);
		});
	});
	describe('folders', () => {
		const folderTree: FolderNode[] = [
			{ id: 'show', name: 'Show', children: [{ id: 'jingles', name: 'Jingles', children: [] }] },
			{ id: 'pop', name: 'Pop', children: [] }
		];
		const treeRow = (name: string) => button(name).closest('li')!;
		const dialog = () => screen.getByRole('dialog');
		const inDialog = (name: string) => within(dialog()).getByRole('button', { name });
		const menuNames = (label: string) =>
			within(screen.getByRole('menu', { name: label }))
				.getAllByRole('menuitem')
				.map((entry) => entry.textContent!.trim());
		const showFolder = '/music/Show';
		const clash = (path: string, name: string) => ({
			path,
			name,
			newName: `${name} (1)`,
			canMerge: true
		});
		const taken = (name: string, newName: string, canMerge = true) => ({
			kind: 'folderNameTaken',
			name,
			newName,
			canMerge
		});

		/** The pointer drag that interact.js was asked for by the rows that match `allowFrom`. */
		function dragBy(allowFrom: string, calls = interactable.draggable.mock.calls) {
			const { listeners } = [...calls]
				.reverse()
				.find(([options]: { allowFrom: string }[]) => options.allowFrom === allowFrom)![0];
			const interaction = { stop: vi.fn() };
			return {
				start: (at: Position) => listeners.start({ clientX0: at.x, clientY0: at.y, interaction }),
				move: (at: Position) => listeners.move({ client: at, interaction }),
				end: (at: Position, keys: { ctrlKey?: boolean } = {}) =>
					listeners.end({ client: at, interaction, ...keys })
			};
		}
		const onRow = (index: number): Position => ({
			x: LIST_LEFT + 20,
			y: LIST_TOP + index * ROW_HEIGHT + 10
		});
		const overTree: Position = { x: 1, y: 1 };

		beforeEach(() => {
			interactable.styleCursor.mockReturnValue(interactable);
			interactable.draggable.mockReturnValue(interactable);
		});

		it('opens on the folder it had, lists it, and marks it in the tree', async () => {
			const { host } = renderLibrary({ folders: folderTree, startFolderId: 'pop' });
			await row(/Help!/);

			expect(host.page).toHaveBeenCalledExactlyOnceWith('pop', '', 0);
			expect(button('Pop')).toHaveAttribute('aria-current', 'true');
		});

		it('opens All media when the folder it had is gone, and when its folder is deleted', async () => {
			const first = renderLibrary({ folders: folderTree, startFolderId: 'gone' });
			await row(/Help!/);
			expect(first.host.page).toHaveBeenCalledExactlyOnceWith('all-media', '', 0);
			first.unmount();

			const { host, rerender } = renderLibrary({ folders: folderTree, startFolderId: 'pop' });
			await row(/Help!/);
			await rerender({ folders: [folderTree[0]] });

			await vi.waitFor(() => expect(host.page).toHaveBeenLastCalledWith('all-media', '', 0));
			expect(button('All media')).toHaveAttribute('aria-current', 'true');
			expect(host.saveOpenFolder).not.toHaveBeenCalled();
		});

		it('opens a folder from the tree and keeps it for the next time, from the top and without a selection', async () => {
			const { host } = renderLibrary({ folders: folderTree });
			await fireEvent.click(await row(/So What/));

			await fireEvent.click(button('Pop'));

			await vi.waitFor(() => expect(host.page).toHaveBeenLastCalledWith('pop', '', 0));
			expect(host.saveOpenFolder).toHaveBeenCalledExactlyOnceWith('pop');
			expect(await row(/So What/)).toHaveAttribute('aria-pressed', 'false');
		});

		describe('the arrow keys in the tree', () => {
			const openName = () =>
				document.querySelector('[data-folder-tree] [aria-current="true"]')!.textContent!.trim();
			const treeNames = () =>
				[...document.querySelectorAll('[data-folder-tree] li')].map((entry) =>
					entry.textContent!.trim()
				);
			/** Presses the key on what has the focus, as the browser does. */
			const press = (key: string, extra: { repeat?: boolean } = {}) =>
				fireEvent.keyDown(document.activeElement!, { key, ...extra });

			it('opens the folder in the row below or above, and takes the focus along', async () => {
				const { host } = renderLibrary({ folders: folderTree });
				await row(/Help!/);
				await fireEvent.click(button('Show the subfolders of Show'));
				button('All media').focus();

				const opened: string[] = [];
				for (const key of [
					'ArrowDown',
					'ArrowDown',
					'ArrowDown',
					'ArrowUp',
					'ArrowUp',
					'ArrowUp'
				]) {
					expect(await press(key)).toBe(false);
					opened.push(openName());
					expect(button(openName())).toHaveFocus();
				}

				expect(opened).toEqual(['Show', 'Jingles', 'Pop', 'Jingles', 'Show', 'All media']);
				expect(vi.mocked(host.saveOpenFolder).mock.calls.flat()).toEqual([
					'show',
					'jingles',
					'pop',
					'jingles',
					'show',
					'all-media'
				]);
				expect(host.page).toHaveBeenLastCalledWith('all-media', '', 0);
			});

			it('skips the subfolders of a folded folder, and folds or unfolds none', async () => {
				renderLibrary({ folders: folderTree, startFolderId: 'jingles' });
				await row(/Help!/);
				await fireEvent.click(button('Hide the subfolders of Show'));
				button('Show').focus();

				await press('ArrowDown');
				expect(openName()).toBe('Pop');
				expect(treeNames()).toEqual(['All media', 'Show', 'Pop']);
				await press('ArrowUp');
				expect(openName()).toBe('Show');
				expect(treeNames()).toEqual(['All media', 'Show', 'Pop']);

				await fireEvent.click(button('Show the subfolders of Show'));
				button('Jingles').focus();
				await press('ArrowDown');
				expect(openName()).toBe('Pop');
				expect(treeNames()).toEqual(['All media', 'Show', 'Jingles', 'Pop']);
			});

			it.each([
				['ArrowUp', 'All media', 'all-media'],
				['ArrowDown', 'Pop', 'pop']
			])('does nothing with %s on "%s"', async (key, name, startFolderId) => {
				const { host } = renderLibrary({ folders: folderTree, startFolderId });
				await fireEvent.click(await row(/So What/));
				button(name).focus();

				expect(await press(key)).toBe(false);

				expect(openName()).toBe(name);
				expect(button(name)).toHaveFocus();
				expect(host.saveOpenFolder).not.toHaveBeenCalled();
				expect(await row(/So What/)).toHaveAttribute('aria-pressed', 'true');
			});

			it('goes on from the row that has the focus, also when that is not the open folder', async () => {
				renderLibrary({ folders: folderTree });
				await row(/Help!/);

				await fireEvent.click(button('Show the subfolders of Show'));
				expect(button('Hide the subfolders of Show')).toHaveFocus();
				await press('ArrowDown');

				expect(openName()).toBe('Jingles');
				expect(button('Jingles')).toHaveFocus();
			});

			// WebKit on a Mac gives a clicked button no focus.
			it('gives the folder that is clicked the focus', async () => {
				renderLibrary({ folders: folderTree });
				await row(/Help!/);

				await fireEvent.click(button('Pop'));
				expect(button('Pop')).toHaveFocus();
				await press('ArrowUp');

				expect(openName()).toBe('Show');
			});

			it('selects and moves no song', async () => {
				const { host } = renderLibrary({ folders: folderTree });
				await fireEvent.click(await row(/So What/));
				button('All media').focus();

				await press('ArrowDown');

				await vi.waitFor(() => expect(host.page).toHaveBeenLastCalledWith('show', '', 0));
				expect(await row(/So What/)).toHaveAttribute('aria-pressed', 'false');
				expect(screen.queryAllByRole('button', { pressed: true })).toHaveLength(0);
				expect(host.move).not.toHaveBeenCalled();
			});

			it('leaves the arrows to the name box while a folder name is typed', async () => {
				const { host } = renderLibrary({ folders: folderTree });
				await row(/Help!/);
				await fireEvent.contextMenu(button('Show'));
				await fireEvent.click(screen.getByRole('menuitem', { name: 'Rename' }));
				const nameBox = screen.getByRole('textbox', { name: 'Name' });

				for (const key of ['ArrowDown', 'ArrowLeft', 'ArrowRight']) {
					expect(await fireEvent.keyDown(nameBox, { key })).toBe(true);
				}

				expect(openName()).toBe('All media');
				expect(treeNames()).toEqual(['All media', 'Show', 'Pop']);
				expect(host.saveOpenFolder).not.toHaveBeenCalled();
			});

			describe('Left and Right', () => {
				const deepTree: FolderNode[] = [
					{
						id: 'show',
						name: 'Show',
						children: [
							{
								id: 'jingles',
								name: 'Jingles',
								children: [{ id: 'short', name: 'Short', children: [] }]
							},
							{ id: 'news', name: 'News', children: [] }
						]
					},
					{ id: 'pop', name: 'Pop', children: [] }
				];
				const renderDeep = async (startFolderId?: string) => {
					const view = renderLibrary({ folders: deepTree, startFolderId });
					await row(/Help!/);
					return view;
				};

				it('unfolds a folded folder with Right, then goes to its first subfolder, and Left folds it again', async () => {
					const { host } = await renderDeep();
					button('Show').focus();

					expect(await press('ArrowRight')).toBe(false);

					expect(treeNames()).toEqual(['All media', 'Show', 'Jingles', 'News', 'Pop']);
					expect(openName()).toBe('All media');
					expect(button('Show')).toHaveFocus();
					expect(host.saveOpenFolder).not.toHaveBeenCalled();

					await press('ArrowRight');
					expect(openName()).toBe('Jingles');
					expect(button('Jingles')).toHaveFocus();
					expect(treeNames()).toEqual(['All media', 'Show', 'Jingles', 'News', 'Pop']);

					await press('ArrowLeft');
					expect(openName()).toBe('Show');
					expect(button('Show')).toHaveFocus();
					await press('ArrowLeft');
					expect(treeNames()).toEqual(['All media', 'Show', 'Pop']);
					expect(openName()).toBe('Show');
					expect(button('Show')).toHaveFocus();
				});

				it('goes to the folder that holds a folder, then folds that folder, then goes up again, and stops at the top level', async () => {
					const { host } = await renderDeep('short');
					button('Short').focus();
					const all = ['All media', 'Show', 'Jingles', 'Short', 'News', 'Pop'];

					await press('ArrowLeft');
					expect(openName()).toBe('Jingles');
					expect(button('Jingles')).toHaveFocus();
					expect(treeNames()).toEqual(all);

					await press('ArrowLeft');
					expect(treeNames()).toEqual(['All media', 'Show', 'Jingles', 'News', 'Pop']);
					expect(openName()).toBe('Jingles');
					expect(button('Jingles')).toHaveFocus();

					await press('ArrowLeft');
					expect(openName()).toBe('Show');
					expect(button('Show')).toHaveFocus();

					await press('ArrowLeft');
					expect(treeNames()).toEqual(['All media', 'Show', 'Pop']);
					expect(openName()).toBe('Show');

					expect(await press('ArrowLeft')).toBe(false);
					expect(treeNames()).toEqual(['All media', 'Show', 'Pop']);
					expect(openName()).toBe('Show');
					expect(vi.mocked(host.saveOpenFolder).mock.calls.flat()).toEqual(['jingles', 'show']);
				});

				it('goes to the folder that holds a folder without subfolders', async () => {
					await renderDeep('news');
					button('News').focus();

					await press('ArrowLeft');

					expect(openName()).toBe('Show');
					expect(button('Show')).toHaveFocus();
				});

				it('keeps the folder open that goes out of sight when its folder is folded', async () => {
					const { host } = await renderDeep('short');
					await vi.waitFor(() => expect(host.page).toHaveBeenLastCalledWith('short', '', 0));
					button('Show').focus();

					await press('ArrowLeft');

					expect(treeNames()).toEqual(['All media', 'Show', 'Pop']);
					expect(button('Show')).toHaveFocus();
					expect(host.page).toHaveBeenLastCalledWith('short', '', 0);
					expect(host.saveOpenFolder).not.toHaveBeenCalled();
				});

				it.each([
					['Right', 'Pop', 'ArrowRight'],
					['Left', 'Pop', 'ArrowLeft'],
					['Right', 'News', 'ArrowRight'],
					['Right', 'All media', 'ArrowRight'],
					['Left', 'All media', 'ArrowLeft']
				])('does nothing with %s on "%s"', async (_name, name, key) => {
					const { host } = await renderDeep('news');
					button(name).focus();

					expect(await press(key)).toBe(false);

					expect(treeNames()).toEqual(['All media', 'Show', 'Jingles', 'News', 'Pop']);
					expect(openName()).toBe('News');
					expect(button(name)).toHaveFocus();
					expect(host.saveOpenFolder).not.toHaveBeenCalled();
				});

				it('works from the arrow of a folder too', async () => {
					await renderDeep();
					button('Show the subfolders of Show').focus();

					await press('ArrowRight');
					expect(treeNames()).toEqual(['All media', 'Show', 'Jingles', 'News', 'Pop']);
					expect(button('Hide the subfolders of Show')).toHaveFocus();

					await press('ArrowLeft');
					expect(treeNames()).toEqual(['All media', 'Show', 'Pop']);
					expect(button('Show the subfolders of Show')).toHaveFocus();
				});

				it.each([
					['Shift+Right', { key: 'ArrowRight', shiftKey: true }],
					['Ctrl+Right', { key: 'ArrowRight', ctrlKey: true }],
					['Cmd+Left', { key: 'ArrowLeft', metaKey: true }],
					['Alt+Left', { key: 'ArrowLeft', altKey: true }]
				])('does nothing and is stopped with %s', async (_name, key) => {
					const { host } = await renderDeep('short');
					button('Jingles').focus();

					expect(await fireEvent.keyDown(button('Jingles'), key)).toBe(false);

					expect(treeNames()).toEqual(['All media', 'Show', 'Jingles', 'Short', 'News', 'Pop']);
					expect(openName()).toBe('Short');
					expect(host.saveOpenFolder).not.toHaveBeenCalled();
				});

				it.each(['ArrowRight', 'ArrowLeft'])(
					'does nothing with %s while a folder is dragged',
					async (key) => {
						const { host } = renderLibrary({ folders: deepTree });
						await row(/Help!/);
						const pointer = dragBy('[data-folder-row]');
						document.elementFromPoint = vi.fn(() => button('Show'));
						button('Show').focus();
						pointer.start(overTree);
						pointer.move({ x: 1, y: 50 });

						expect(await press(key)).toBe(false);

						expect(treeNames()).toEqual(['All media', 'Show', 'Pop']);
						expect(openName()).toBe('All media');
						expect(button('Show')).toHaveFocus();
						expect(host.saveOpenFolder).not.toHaveBeenCalled();
						pointer.end(overTree);
					}
				);
			});

			it('opens nothing while a folder is dragged', async () => {
				const { host } = renderLibrary({ folders: folderTree });
				await row(/Help!/);
				const pointer = dragBy('[data-folder-row]');
				document.elementFromPoint = vi.fn(() => button('Show'));
				button('Show').focus();
				pointer.start(overTree);
				pointer.move({ x: 1, y: 50 });

				expect(await press('ArrowDown')).toBe(false);

				expect(openName()).toBe('All media');
				expect(button('Show')).toHaveFocus();
				expect(host.saveOpenFolder).not.toHaveBeenCalled();
				pointer.end(overTree);
			});

			it('goes on row by row while the key is held, and a list that loads late never shows', async () => {
				const answers = new Map<string, (page: ItemPage) => void>();
				const page = vi.fn<LibraryHost['page']>((folderId) =>
					folderId === 'all-media'
						? Promise.resolve(pageAt(0, 2, [help, soWhat]))
						: new Promise((resolve) => answers.set(folderId, resolve))
				);
				renderLibrary({ folders: folderTree, page });
				await row(/Help!/);
				await fireEvent.click(button('Show the subfolders of Show'));
				button('All media').focus();

				await press('ArrowDown');
				await press('ArrowDown', { repeat: true });
				await press('ArrowDown', { repeat: true });
				expect(openName()).toBe('Pop');
				answers.get('show')!(pageAt(0, 1, [item(7, { title: 'Of Show' })]));
				await vi.waitFor(() => expect(answers.has('pop')).toBe(true));
				expect(screen.queryByText('Of Show')).not.toBeInTheDocument();
				answers.get('pop')!(pageAt(0, 1, [item(8, { title: 'Of Pop' })]));

				expect(await screen.findByText('Of Pop')).toBeInTheDocument();
				expect(screen.queryByText('Of Show')).not.toBeInTheDocument();
				expect(answers.has('jingles')).toBe(false);
			});

			describe('in a tree that scrolls', () => {
				const FOLDER_HEIGHT = 28;
				const VIEW_HEIGHT = 100;
				const TREE_TOP = 50;
				const names = ['A', 'B', 'C', 'D', 'E', 'F', 'G', 'H'];

				async function renderScrolling() {
					renderLibrary({ folders: names.map((name) => ({ id: name, name, children: [] })) });
					await row(/Help!/);
					const tree = document.querySelector<HTMLElement>('[data-folder-tree]')!;
					const box = (top: number, height: number) =>
						({ top, bottom: top + height, height }) as DOMRect;
					vi.mocked(HTMLElement.prototype.getBoundingClientRect).mockImplementation(function (
						this: HTMLElement
					) {
						if (this === tree) return box(TREE_TOP, VIEW_HEIGHT);
						const index = [...tree.querySelectorAll('li')].indexOf(this as HTMLLIElement);
						return index === -1
							? box(0, 0)
							: box(TREE_TOP + index * FOLDER_HEIGHT - tree.scrollTop, FOLDER_HEIGHT);
					});
					const isInView = () => {
						const { top, bottom } = document.activeElement!.closest('li')!.getBoundingClientRect();
						return top >= TREE_TOP && bottom <= TREE_TOP + VIEW_HEIGHT;
					};
					return { tree, isInView };
				}

				it('scrolls the row into view, and only when it is out of sight', async () => {
					const { tree, isInView } = await renderScrolling();
					button('All media').focus();

					await press('ArrowDown');
					expect(tree.scrollTop).toBe(0);
					for (let i = 0; i < names.length - 1; i++) {
						await press('ArrowDown');
						expect(isInView()).toBe(true);
					}
					expect(openName()).toBe('H');
					const atTheEnd = tree.scrollTop;
					expect(atTheEnd).toBeGreaterThan(0);
					await press('ArrowUp');
					expect(tree.scrollTop).toBe(atTheEnd);
					for (let i = 0; i < names.length - 1; i++) {
						await press('ArrowUp');
						expect(isInView()).toBe(true);
					}
					expect(openName()).toBe('All media');
				});

				it('leaves the scrolling around the tree alone', async () => {
					await renderScrolling();
					button('All media').focus();
					const focus = vi.spyOn(HTMLElement.prototype, 'focus');

					await press('ArrowDown');

					expect(button('A')).toHaveFocus();
					expect(focus.mock.calls).toEqual([[{ preventScroll: true }]]);
				});
			});
		});

		it('shows the empty state of a folder', async () => {
			renderLibrary({ folders: folderTree, startFolderId: 'pop', total: 0, first: [] });

			expect(await screen.findByText('This folder is empty')).toBeInTheDocument();
		});

		it('searches the open folder or, with the switch, the whole library; the switch hides in All media without moving a thing', async () => {
			const { host } = renderLibrary({ folders: folderTree, startFolderId: 'pop' });
			await row(/Help!/);
			const scope = screen.getByRole('combobox', { name: 'Search in' });
			const place = scope.parentElement!;
			const shownClasses = place.className;
			expect(scope).toHaveValue('list');

			await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'miles' } });
			await vi.waitFor(() => expect(host.page).toHaveBeenLastCalledWith('pop', 'miles', 0));
			await fireEvent.change(scope, { target: { value: 'library' } });
			await vi.waitFor(() => expect(host.page).toHaveBeenLastCalledWith('all-media', 'miles', 0));

			await fireEvent.click(button('All media'));
			expect(place).toHaveClass('invisible');
			expect(place.className.replace(' invisible', '')).toBe(shownClasses);
			expect(scope).toBeDisabled();
		});

		it('moves the selected songs to a folder from the menu, or adds them to any folder', async () => {
			const { host } = renderLibrary({ folders: folderTree, startFolderId: 'pop' });
			await fireEvent.contextMenu(await row(/So What/));

			expect(menuNames('Menu')).toEqual([
				'Copy',
				'Move to folder',
				'Add to folder',
				'Remove from this folder',
				'Remove from the library',
				'Delete from device',
				'Select all',
				'Sort all'
			]);
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Move to folder' }));
			expect(screen.queryByRole('menuitem', { name: 'Pop' })).not.toBeInTheDocument();
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Show / Jingles' }));
			expect(host.moveTo).toHaveBeenCalledExactlyOnceWith('pop', [2], 'jingles', null);

			await fireEvent.contextMenu(await row(/Help!/));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Add to folder' }));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Pop' }));
			expect(host.addTo).toHaveBeenCalledExactlyOnceWith('pop', [1], 'pop', null);
		});

		it('sorts a folder by the date added to it or to the library', async () => {
			const { host } = renderLibrary({ folders: folderTree, startFolderId: 'pop' });
			await fireEvent.contextMenu(await row(/So What/));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Sort all' }));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Date added to this list' }));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Ascending' }));

			expect(host.sort).toHaveBeenCalledExactlyOnceWith('pop', 'dateAddedToList', 'ascending');
			expect(screen.queryByRole('menuitem', { name: 'Date added' })).not.toBeInTheDocument();
		});

		describe('"Remove from this folder"', () => {
			const removeFromFolder = async () => {
				await fireEvent.contextMenu(await row(/So What/));
				await fireEvent.click(screen.getByRole('menuitem', { name: 'Remove from this folder' }));
			};

			it('asks first, with "Don\'t ask again" off', async () => {
				const { host } = renderLibrary({ folders: folderTree, startFolderId: 'pop' });

				await removeFromFolder();

				expect(dialog()).toHaveAccessibleName('Remove from this folder');
				expect(dialog()).toHaveTextContent('Remove 1 song from "Pop"?');
				expect(dialog()).toHaveTextContent('They stay in the library and in All media.');
				expect(screen.getByRole('checkbox', { name: "Don't ask again" })).not.toBeChecked();
				await fireEvent.click(inDialog('Remove from this folder'));
				expect(host.remove).toHaveBeenCalledExactlyOnceWith('pop', [2]);
				expect(host.stopAskingBeforeRemoving).not.toHaveBeenCalled();
			});

			it('stops asking with "Don\'t ask again"', async () => {
				const { host } = renderLibrary({ folders: folderTree, startFolderId: 'pop' });
				await removeFromFolder();

				await fireEvent.click(screen.getByRole('checkbox', { name: "Don't ask again" }));
				await fireEvent.click(inDialog('Remove from this folder'));

				expect(host.stopAskingBeforeRemoving).toHaveBeenCalledOnce();
				expect(host.remove).toHaveBeenCalledExactlyOnceWith('pop', [2]);
			});

			it('says so when "Don\'t ask again" is not saved, and still removes', async () => {
				const { host } = renderLibrary({
					folders: folderTree,
					startFolderId: 'pop',
					stopAskingBeforeRemoving: vi
						.fn<LibraryHost['stopAskingBeforeRemoving']>()
						.mockRejectedValue({ kind: 'busy' })
				});
				await removeFromFolder();

				await fireEvent.click(screen.getByRole('checkbox', { name: "Don't ask again" }));
				await fireEvent.click(inDialog('Remove from this folder'));

				expect(host.remove).toHaveBeenCalledExactlyOnceWith('pop', [2]);
				await vi.waitFor(() =>
					expect(openToasts()).toEqual([toastWith('error', 'Couldn\'t save "Don\'t ask again".')])
				);
			});

			it('removes at once while the setting is off, and keeps nothing for Cancel', async () => {
				const off = renderLibrary({
					folders: folderTree,
					startFolderId: 'pop',
					askBeforeRemoving: false
				});
				await removeFromFolder();
				expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
				expect(off.host.remove).toHaveBeenCalledExactlyOnceWith('pop', [2]);
				off.unmount();

				const { host } = renderLibrary({ folders: folderTree, startFolderId: 'pop' });
				await removeFromFolder();
				await fireEvent.click(inDialog('Cancel'));
				expect(host.remove).not.toHaveBeenCalled();
			});
		});

		it('takes the songs of a folder out of the library after asking', async () => {
			const { host } = renderLibrary({ folders: folderTree, startFolderId: 'pop' });
			await fireEvent.contextMenu(await row(/So What/));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Remove from the library' }));

			await fireEvent.click(inDialog('Remove from the library'));

			expect(host.removeFromLibrary).toHaveBeenCalledExactlyOnceWith('pop', [2]);
			expect(host.remove).not.toHaveBeenCalled();
		});

		describe('adding folders from disk', () => {
			const pick = (check: Awaited<ReturnType<LibraryHost['checkAdd']>>) =>
				renderLibrary({
					folders: folderTree,
					pickFolders: vi.fn<LibraryHost['pickFolders']>(async () => check.folders),
					checkAdd: vi.fn<LibraryHost['checkAdd']>(async () => check)
				});

			it('asks with "Keep the subfolders as folders" off, and adds as answered', async () => {
				const { host } = pick({
					folders: [showFolder],
					hasSubfolders: true,
					files: [],
					skipped: [],
					clashes: []
				});

				await fireEvent.click(button('Add a folder'));

				await vi.waitFor(() => expect(dialog()).toHaveAccessibleName('Add a folder'));
				expect(dialog()).toHaveTextContent('Add the songs of this folder to "All media"?');
				const checkbox = screen.getByRole('checkbox', { name: 'Keep the subfolders as folders' });
				expect(checkbox).not.toBeChecked();
				await fireEvent.click(checkbox);
				await fireEvent.click(inDialog('Add'));
				expect(host.add).toHaveBeenCalledExactlyOnceWith({
					paths: [showFolder],
					folderId: 'all-media',
					beforeEntryId: null,
					keepSubfolders: true,
					asFolders: false,
					folderLine: null,
					choices: []
				});
			});

			it('adds nothing for Cancel', async () => {
				const { host } = pick({
					folders: [showFolder],
					hasSubfolders: true,
					files: [],
					skipped: [],
					clashes: []
				});
				await fireEvent.click(button('Add a folder'));
				await vi.waitFor(() => expect(dialog()).toBeInTheDocument());

				await fireEvent.click(inDialog('Cancel'));

				expect(host.add).not.toHaveBeenCalled();
				expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			});

			it('asks about a taken name: "Merge" or the numbered name, and that merging can\'t be undone', async () => {
				const { host } = pick({
					folders: [showFolder],
					hasSubfolders: true,
					files: [],
					skipped: [],
					clashes: [clash(showFolder, 'Show')]
				});
				await fireEvent.click(button('Add a folder'));
				await vi.waitFor(() => expect(dialog()).toBeInTheDocument());
				await fireEvent.click(screen.getByRole('checkbox'));
				await fireEvent.click(inDialog('Add'));

				expect(dialog()).toHaveAccessibleName('This name is taken');
				expect(dialog()).toHaveTextContent('A folder named "Show" is already there.');
				expect(dialog()).toHaveTextContent("Merging can't be undone.");
				expect(screen.queryByRole('checkbox')).not.toBeInTheDocument();
				expect(inDialog('Merge')).toBeInTheDocument();
				await fireEvent.click(inDialog('Use "Show (1)"'));

				expect(host.add).toHaveBeenCalledExactlyOnceWith({
					paths: [showFolder],
					folderId: 'all-media',
					beforeEntryId: null,
					keepSubfolders: true,
					asFolders: false,
					folderLine: null,
					choices: [{ path: showFolder, choice: { kind: 'name', name: 'Show (1)' } }]
				});
			});

			it('asks about several taken names one by one, with "Do this for the others too"', async () => {
				const paths = ['/music/A', '/music/B', '/music/C', '/music/D'];
				const { host } = pick({
					folders: paths,
					hasSubfolders: true,
					files: [],
					skipped: [],
					clashes: paths.map((path) => clash(path, path.slice(-1)))
				});
				await fireEvent.click(button('Add a folder'));
				await vi.waitFor(() => expect(dialog()).toBeInTheDocument());
				await fireEvent.click(screen.getByRole('checkbox'));
				await fireEvent.click(inDialog('Add'));

				const forTheOthers = () =>
					screen.getByRole('checkbox', { name: 'Do this for the others too' });
				expect(dialog()).toHaveTextContent('A folder named "A" is already there.');
				expect(forTheOthers()).not.toBeChecked();
				await fireEvent.click(inDialog('Merge'));
				expect(dialog()).toHaveTextContent('A folder named "B" is already there.');
				expect(forTheOthers()).not.toBeChecked();
				await fireEvent.click(inDialog('Use "B (1)"'));
				expect(dialog()).toHaveTextContent('A folder named "C" is already there.');
				await fireEvent.click(forTheOthers());
				await fireEvent.click(inDialog('Use "C (1)"'));

				expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
				expect(host.add).toHaveBeenCalledExactlyOnceWith({
					paths,
					folderId: 'all-media',
					beforeEntryId: null,
					keepSubfolders: true,
					asFolders: false,
					folderLine: null,
					choices: [
						{ path: '/music/A', choice: { kind: 'merge' } },
						{ path: '/music/B', choice: { kind: 'name', name: 'B (1)' } },
						{ path: '/music/C', choice: { kind: 'name', name: 'C (1)' } },
						{ path: '/music/D', choice: { kind: 'name', name: 'D (1)' } }
					]
				});
			});

			it('asks the last of several taken names without "Do this for the others too"', async () => {
				const paths = ['/music/A', '/music/B'];
				pick({
					folders: paths,
					hasSubfolders: true,
					files: [],
					skipped: [],
					clashes: paths.map((path) => clash(path, path.slice(-1)))
				});
				await fireEvent.click(button('Add a folder'));
				await vi.waitFor(() => expect(dialog()).toBeInTheDocument());
				await fireEvent.click(screen.getByRole('checkbox'));
				await fireEvent.click(inDialog('Add'));
				await fireEvent.click(inDialog('Merge'));

				expect(dialog()).toHaveTextContent('A folder named "B" is already there.');
				expect(screen.queryByRole('checkbox')).not.toBeInTheDocument();
			});

			it('keeps the spot of a drop while it asks', async () => {
				const { host, dropFiles } = renderLibrary({
					total: 10,
					first: [],
					checkAdd: vi.fn<LibraryHost['checkAdd']>(async () => ({
						folders: [showFolder],
						hasSubfolders: false,
						files: [],
						skipped: [],
						clashes: []
					}))
				});
				await screen.findByText('Song 0');
				dropFiles({ paths: [showFolder], ...atLine(3) });
				await vi.waitFor(() => expect(dialog()).toBeInTheDocument());

				await scrollTo(5 * ROW_HEIGHT);
				await fireEvent.click(inDialog('Add'));

				expect(host.add).toHaveBeenCalledExactlyOnceWith(
					expect.objectContaining({ folderId: 'all-media', beforeEntryId: 4 })
				);
			});
		});

		describe('the focus when the folder that has it goes', () => {
			const withoutPop = [folderTree[0]];
			/** Opens the menu of the folder and deletes it, up to the answer of the host. */
			async function deleteFolder(name: string) {
				button(name).focus();
				await fireEvent.contextMenu(button(name));
				await fireEvent.click(screen.getByRole('menuitem', { name: 'Delete' }));
				await fireEvent.click(inDialog('Delete'));
			}

			it('goes to All media when the open folder is deleted, and Down goes on from there', async () => {
				const { rerender } = renderLibrary({ folders: folderTree, startFolderId: 'pop' });
				await row(/Help!/);
				button('Pop').focus();

				await rerender({ folders: withoutPop });

				await vi.waitFor(() => expect(button('All media')).toHaveFocus());
				expect(button('All media')).toHaveAttribute('aria-current', 'true');
				await fireEvent.keyDown(document.activeElement!, { key: 'ArrowDown' });
				expect(button('Show')).toHaveFocus();
				expect(button('Show')).toHaveAttribute('aria-current', 'true');
				expect(screen.queryAllByRole('button', { pressed: true })).toEqual([]);
			});

			it('goes to the open folder when another folder is deleted, and opens nothing', async () => {
				const { host, rerender } = renderLibrary({ folders: folderTree, startFolderId: 'show' });
				await row(/Help!/);
				button('Pop').focus();

				await rerender({ folders: withoutPop });

				await vi.waitFor(() => expect(button('Show')).toHaveFocus());
				expect(host.saveOpenFolder).not.toHaveBeenCalled();
			});

			it('goes to the folder that shows around the open one when that is folded away', async () => {
				const { rerender } = renderLibrary({ folders: folderTree, startFolderId: 'jingles' });
				await row(/Help!/);
				await fireEvent.click(button('Hide the subfolders of Show'));
				button('Pop').focus();

				await rerender({ folders: withoutPop });

				await vi.waitFor(() => expect(button('Show')).toHaveFocus());
			});

			it.each([
				['before', true],
				['after', false]
			])(
				'goes to the open folder after "Delete" in the menu, when the tree changes %s the host answers',
				async (_name, changesFirst) => {
					let answerHost: (value: unknown) => void = () => {};
					const { rerender } = renderLibrary({
						folders: folderTree,
						startFolderId: 'show',
						deleteFolder: vi.fn<LibraryHost['deleteFolder']>(
							() => new Promise((resolve) => (answerHost = resolve))
						)
					});
					await row(/Help!/);
					await deleteFolder('Pop');

					if (changesFirst) await rerender({ folders: withoutPop });
					answerHost(null);
					await tick();
					if (!changesFirst) await rerender({ folders: withoutPop });

					await vi.waitFor(() => expect(button('Show')).toHaveFocus());
				}
			);

			it('stays where it is when it is not on the folder that goes', async () => {
				const { rerender } = renderLibrary({ folders: folderTree, startFolderId: 'pop' });
				await row(/Help!/);

				await rerender({ folders: withoutPop });
				await tick();
				expect(document.body).toHaveFocus();

				await rerender({ folders: folderTree });
				screen.getByRole('searchbox').focus();
				await rerender({ folders: withoutPop });
				await tick();
				expect(screen.getByRole('searchbox')).toHaveFocus();

				await rerender({ folders: folderTree });
				button('Show').focus();
				await rerender({ folders: withoutPop });
				await tick();
				expect(button('Show')).toHaveFocus();
			});

			it('is not taken from the search box when the user went there before the host answered', async () => {
				let answerHost: (value: unknown) => void = () => {};
				const { rerender } = renderLibrary({
					folders: folderTree,
					deleteFolder: vi.fn<LibraryHost['deleteFolder']>(
						() => new Promise((resolve) => (answerHost = resolve))
					)
				});
				await row(/Help!/);
				await deleteFolder('Pop');
				screen.getByRole('searchbox').focus();

				await rerender({ folders: withoutPop });
				answerHost(null);
				await tick();
				await tick();

				expect(screen.getByRole('searchbox')).toHaveFocus();
			});

			it('stays on the folder when a new name moves its row', async () => {
				const { rerender } = renderLibrary({ folders: folderTree, startFolderId: 'pop' });
				await row(/Help!/);
				button('Pop').focus();

				await rerender({ folders: [{ ...folderTree[1], name: 'Zoo' }, folderTree[0]] });
				await tick();
				await rerender({ folders: [folderTree[0], { ...folderTree[1], name: 'Zoo' }] });

				await vi.waitFor(() => expect(button('Zoo')).toHaveFocus());
			});
		});

		describe('the folder menu in the tree', () => {
			it('has what changes the folder, and only "New folder" on All media', async () => {
				renderLibrary({ folders: folderTree });

				await fireEvent.contextMenu(button('Pop'));
				expect(menuNames('Folders')).toEqual([
					'New folder',
					'Rename',
					'Move to',
					'Sort subfolders by name',
					'Delete'
				]);
				await fireEvent.keyDown(screen.getByRole('menuitem', { name: 'New folder' }), {
					key: 'Escape'
				});

				await fireEvent.contextMenu(button('All media'));
				expect(menuNames('Folders')).toEqual(['New folder', 'Sort folders by name']);
			});

			it('creates a folder, and offers the free numbered name when the name is taken', async () => {
				const createFolder = vi
					.fn<LibraryHost['createFolder']>()
					.mockRejectedValueOnce(taken('Pop', 'Pop (1)'))
					.mockResolvedValue('pop-1');
				renderLibrary({ folders: folderTree, createFolder });
				await row(/Help!/);

				await fireEvent.click(button('New folder'));
				expect(dialog()).toHaveAccessibleName('New folder');
				await fireEvent.input(screen.getByRole('textbox', { name: 'Name' }), {
					target: { value: 'pop' }
				});
				await fireEvent.click(inDialog('Create'));

				await vi.waitFor(() =>
					expect(dialog()).toHaveTextContent('A folder named "Pop" is already there.')
				);
				await fireEvent.click(inDialog('Use "Pop (1)"'));
				expect(createFolder.mock.calls).toEqual([
					[null, 'pop'],
					[null, 'Pop (1)']
				]);
				await vi.waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument());
			});

			it('creates a subfolder from the menu of a folder, which unfolds to show it', async () => {
				const { host } = renderLibrary({ folders: folderTree });
				await fireEvent.contextMenu(button('Show'));
				await fireEvent.click(screen.getByRole('menuitem', { name: 'New folder' }));
				await fireEvent.input(screen.getByRole('textbox', { name: 'Name' }), {
					target: { value: 'Ads' }
				});

				await fireEvent.click(inDialog('Create'));

				expect(host.createFolder).toHaveBeenCalledExactlyOnceWith('show', 'Ads');
				await vi.waitFor(() => expect(button('Jingles')).toBeInTheDocument());
			});

			it('renames a folder, and asks to merge or number on a taken name, then follows the merge', async () => {
				const renameFolder = vi
					.fn<LibraryHost['renameFolder']>()
					.mockRejectedValueOnce(taken('Show', 'Show (1)'))
					.mockResolvedValue('show');
				const { host } = renderLibrary({ folders: folderTree, startFolderId: 'pop', renameFolder });
				await fireEvent.contextMenu(button('Pop'));
				await fireEvent.click(screen.getByRole('menuitem', { name: 'Rename' }));
				expect(screen.getByRole('textbox', { name: 'Name' })).toHaveValue('Pop');
				await fireEvent.input(screen.getByRole('textbox', { name: 'Name' }), {
					target: { value: 'Show' }
				});

				await fireEvent.click(inDialog('Rename'));
				await vi.waitFor(() => expect(dialog()).toHaveAccessibleName('This name is taken'));
				expect(dialog()).toHaveTextContent("Merging can't be undone.");
				await fireEvent.click(inDialog('Merge'));

				expect(renameFolder.mock.calls).toEqual([
					['pop', 'Show', 'refuse'],
					['pop', 'Show', 'merge']
				]);
				await vi.waitFor(() => expect(host.saveOpenFolder).toHaveBeenCalledWith('show'));
			});

			it('moves a folder from its menu, never into itself or a folder of its own', async () => {
				const { host } = renderLibrary({ folders: folderTree });
				await fireEvent.contextMenu(button('Show'));
				await fireEvent.click(screen.getByRole('menuitem', { name: 'Move to' }));

				expect(screen.queryByRole('menuitem', { name: 'Show / Jingles' })).not.toBeInTheDocument();
				expect(screen.queryByRole('menuitem', { name: 'Top level' })).not.toBeInTheDocument();
				await fireEvent.click(screen.getByRole('menuitem', { name: 'Pop' }));

				expect(host.moveFolder).toHaveBeenCalledExactlyOnceWith('show', 'pop', null, 'refuse');
			});

			it('deletes a folder after asking, every time', async () => {
				const { host } = renderLibrary({ folders: folderTree });
				await fireEvent.contextMenu(button('Show'));
				await fireEvent.click(screen.getByRole('menuitem', { name: 'Delete' }));

				expect(dialog()).toHaveAccessibleName('Delete folder');
				expect(dialog()).toHaveTextContent('Delete "Show" and its subfolders?');
				expect(dialog()).toHaveTextContent('The songs stay in the library and in All media.');
				expect(screen.queryByRole('checkbox')).not.toBeInTheDocument();
				await fireEvent.click(inDialog('Delete'));

				expect(host.deleteFolder).toHaveBeenCalledExactlyOnceWith('show');
			});
		});

		describe('the order of the folders', () => {
			const orderTree: FolderNode[] = [
				{
					id: 'zebra',
					name: 'Zebra',
					children: [
						{ id: 'zulu', name: 'Zulu', children: [] },
						{ id: 'alpha', name: 'Alpha', children: [] }
					]
				},
				{ id: 'apple', name: 'Apple', children: [] },
				{ id: 'mango', name: 'Mango', children: [] }
			];
			const TREE_ROW = 28;
			const FILES = { files: true, folders: false };
			const FOLDERS = { files: false, folders: true };
			const BOTH = { files: true, folders: true };
			const popFolder = '/music/Pop';
			const file = '/music/a.mp3';
			/** The row at `index` of the tree, from All media at 0, and where on it the pointer is. */
			const at = (index: number, part: 'above' | 'inside' | 'below'): Position => ({
				x: 5,
				y: index * TREE_ROW + { above: 3, inside: 14, below: 25 }[part]
			});
			const treeLine = () => document.querySelector<HTMLElement>('[data-folder-drop-line]');
			const lit = () =>
				[...document.querySelectorAll('[data-folder-tree] [data-highlighted]')].map((entry) =>
					entry.textContent!.trim()
				);
			const rowNames = () =>
				[...document.querySelectorAll('[data-folder-tree] > li')].map((entry) =>
					entry.textContent!.trim()
				);

			/** Lays the rows of the tree out, so a pointer is at the top, the middle or the bottom of one. */
			function layOutTree() {
				const rectOf = vi.mocked(HTMLElement.prototype.getBoundingClientRect);
				const other = rectOf.getMockImplementation()!;
				rectOf.mockImplementation(function (this: HTMLElement) {
					const tree = this.parentElement;
					if (!tree?.matches('[data-folder-tree]')) return other.call(this);
					const top = [...tree.children].indexOf(this) * TREE_ROW;
					return {
						top,
						bottom: top + TREE_ROW,
						left: 0,
						right: 120,
						height: TREE_ROW,
						width: 120,
						x: 0,
						y: top,
						toJSON: () => ({})
					} as DOMRect;
				});
			}

			async function renderOver(under: () => Element, options: RenderOptions = {}) {
				const view = renderLibrary({ folders: orderTree, startFolderId: 'mango', ...options });
				await row(/Help!/);
				layOutTree();
				document.elementFromPoint = vi.fn(() => under());
				return view;
			}

			describe('the order in the menus', () => {
				it('lists "Move to folder" and "Add to folder" in the order of the tree, not by name', async () => {
					renderLibrary({ folders: orderTree, startFolderId: 'mango' });
					await fireEvent.contextMenu(await row(/So What/));

					await fireEvent.click(screen.getByRole('menuitem', { name: 'Move to folder' }));
					expect(menuNames('Move to folder')).toEqual([
						'Zebra',
						'Zebra / Zulu',
						'Zebra / Alpha',
						'Apple'
					]);
					await fireEvent.keyDown(screen.getByRole('menuitem', { name: 'Apple' }), {
						key: 'Escape'
					});
					await fireEvent.contextMenu(await row(/So What/));
					await fireEvent.click(screen.getByRole('menuitem', { name: 'Add to folder' }));

					expect(menuNames('Add to folder')).toEqual([
						'Zebra',
						'Zebra / Zulu',
						'Zebra / Alpha',
						'Apple',
						'Mango'
					]);
				});

				it('lists the folders of "Move to" in the menu of a folder in the order of the tree', async () => {
					renderLibrary({ folders: orderTree });

					await fireEvent.contextMenu(button('Mango'));
					await fireEvent.click(screen.getByRole('menuitem', { name: 'Move to' }));

					expect(menuNames('Move to')).toEqual(['Zebra', 'Zebra / Zulu', 'Zebra / Alpha', 'Apple']);
				});
			});

			describe('the menu to sort', () => {
				it('sorts the subfolders of a folder by name, from its menu', async () => {
					const { host } = renderLibrary({ folders: orderTree });

					await fireEvent.contextMenu(button('Zebra'));
					await fireEvent.click(screen.getByRole('menuitem', { name: 'Sort subfolders by name' }));

					expect(host.sortFolders).toHaveBeenCalledExactlyOnceWith('zebra');
				});

				it('leaves "Sort subfolders by name" off for a folder with fewer than two subfolders', async () => {
					renderLibrary({ folders: orderTree });

					await fireEvent.contextMenu(button('Apple'));

					expect(screen.getByRole('menuitem', { name: 'Sort subfolders by name' })).toBeDisabled();
				});

				it('sorts the top level from the empty part of the tree, and from All media', async () => {
					const { host } = renderLibrary({ folders: orderTree });

					await fireEvent.contextMenu(document.querySelector('[data-folder-tree]')!);
					expect(menuNames('Folders')).toEqual(['New folder', 'Sort folders by name']);
					await fireEvent.click(screen.getByRole('menuitem', { name: 'Sort folders by name' }));
					await fireEvent.contextMenu(button('All media'));
					await fireEvent.click(screen.getByRole('menuitem', { name: 'Sort folders by name' }));

					expect(host.sortFolders).toHaveBeenCalledTimes(2);
					expect(host.sortFolders).toHaveBeenNthCalledWith(1, null);
					expect(host.sortFolders).toHaveBeenNthCalledWith(2, null);
				});

				it('creates a top level folder from the empty part of the tree too', async () => {
					renderLibrary({ folders: orderTree });

					await fireEvent.contextMenu(document.querySelector('[data-folder-tree]')!);
					await fireEvent.click(screen.getByRole('menuitem', { name: 'New folder' }));

					expect(dialog()).toHaveAccessibleName('New folder');
				});

				it('takes a right click beside a folder name for the menu of that folder', async () => {
					renderLibrary({ folders: orderTree });

					await fireEvent.contextMenu(treeRow('Zebra'));

					expect(menuNames('Folders')).toContain('Sort subfolders by name');
				});

				it('leaves "Sort folders by name" off with fewer than two folders', async () => {
					renderLibrary({ folders: [orderTree[1]] });

					await fireEvent.contextMenu(button('All media'));

					expect(screen.getByRole('menuitem', { name: 'Sort folders by name' })).toBeDisabled();
				});

				it('says when the folders could not be sorted', async () => {
					renderLibrary({
						folders: orderTree,
						sortFolders: vi.fn<LibraryHost['sortFolders']>(async () => {
							throw { kind: 'unknown' };
						})
					});

					await fireEvent.contextMenu(button('All media'));
					await fireEvent.click(screen.getByRole('menuitem', { name: 'Sort folders by name' }));

					await vi.waitFor(() =>
						expect(openToasts()).toEqual([toastWith('error', "Couldn't sort the folders.")])
					);
				});
			});

			describe('"Undo" of a sort of folders', () => {
				it('shows in every folder, and undoes the sort of folders and not that of a list', async () => {
					const { host } = renderLibrary({ folders: orderTree, undoableFolders: 'sort' });
					await row(/Help!/);

					await fireEvent.click(screen.getByRole('button', { name: 'Undo' }));

					expect(host.undoFolders).toHaveBeenCalledOnce();
					expect(host.undoSort).not.toHaveBeenCalled();
					expect(screen.getByRole('button', { name: 'Undo' })).toHaveAttribute(
						'title',
						'Put the folders back in the order they had before the sort'
					);
				});

				it('undoes it with Ctrl+Z, in the folder tree too', async () => {
					const { host } = renderLibrary({ folders: orderTree, undoableFolders: 'sort' });
					await row(/Help!/);

					const allowed = await fireEvent.keyDown(button('Zebra'), { key: 'z', ctrlKey: true });

					expect(host.undoFolders).toHaveBeenCalledOnce();
					expect(host.undoSort).not.toHaveBeenCalled();
					expect(allowed).toBe(false);
				});

				it('puts a moved folder back with the button and with Ctrl+Z, and says what it does', async () => {
					const { host } = renderLibrary({ folders: orderTree, undoableFolders: 'move' });
					await row(/Help!/);
					const undoButton = screen.getByRole('button', { name: 'Undo' });
					expect(undoButton).toHaveAttribute('title', 'Put the folder back where it was');

					await fireEvent.click(undoButton);
					await fireEvent.keyDown(button('Zebra'), { key: 'z', ctrlKey: true });

					expect(host.undoFolders).toHaveBeenCalledTimes(2);
					expect(host.undoSort).not.toHaveBeenCalled();
					expect(openToasts()).toEqual([]);
				});

				it.each([
					[1, '"Live" is back without 1 song that isn\'t in the merged folder any more.'],
					[1200, '"Live" is back without 1,200 songs that aren\'t in the merged folder any more.']
				])('says that a folder came back without %i of its songs', async (count, text) => {
					renderLibrary({
						folders: orderTree,
						undoableFolders: 'move',
						undoFolders: vi
							.fn<LibraryHost['undoFolders']>()
							.mockResolvedValue({ folderName: 'Live', count })
					});
					await row(/Help!/);

					await fireEvent.click(screen.getByRole('button', { name: 'Undo' }));

					await vi.waitFor(() => expect(openToasts()).toEqual([toastWith('info', text)]));
				});

				it('says why a moved folder can not go back', async () => {
					renderLibrary({
						folders: orderTree,
						undoableFolders: 'move',
						undoFolders: vi
							.fn<LibraryHost['undoFolders']>()
							.mockRejectedValue({ kind: 'folderCannotGoBack', name: 'Live', problem: 'nameTaken' })
					});
					await row(/Help!/);

					await fireEvent.click(screen.getByRole('button', { name: 'Undo' }));

					await vi.waitFor(() =>
						expect(openToasts()).toEqual([
							toastWith(
								'warning',
								'"Live" can\'t go back, because another folder in its old place has that name now.'
							)
						])
					);
				});

				it('is not there when nothing can be undone', async () => {
					const { host } = renderLibrary({ folders: orderTree });
					await row(/Help!/);

					await fireEvent.keyDown(button('Zebra'), { key: 'z', ctrlKey: true });

					expect(screen.queryByRole('button', { name: 'Undo' })).not.toBeInTheDocument();
					expect(host.undoFolders).not.toHaveBeenCalled();
				});

				it('still undoes the sort of a list when no sort of folders can be undone', async () => {
					const { host } = renderLibrary({ folders: orderTree, canUndoSort: true });
					await row(/Help!/);

					await fireEvent.click(screen.getByRole('button', { name: 'Undo' }));

					expect(host.undoSort).toHaveBeenCalledExactlyOnceWith('all-media');
					expect(host.undoFolders).not.toHaveBeenCalled();
				});
			});

			describe('files and folders from the file manager at a line of the tree', () => {
				it.each([
					['the top of a row', 3, 'above'],
					['the bottom of a row', 3, 'below']
				] as const)(
					'draws a line at %s for a folder, and lights up no folder',
					async (_name, index, edge) => {
						const view = await renderOver(() => button('Mango'));

						await view.rerender({ dragOver: { ...at(index, edge), dragged: FOLDERS } });

						expect(treeLine()).toHaveAttribute('data-edge', edge);
						expect(treeLine()!.closest('li')).toBe(treeRow('Mango'));
						expect(lit()).toEqual([]);
						expect(document.querySelector('[data-folder-tree]')).not.toHaveClass('ring-2');
					}
				);

				it('means into the folder in the middle of a row, with no line', async () => {
					const view = await renderOver(() => button('Mango'));

					await view.rerender({ dragOver: { ...at(3, 'inside'), dragged: FOLDERS } });

					expect(treeLine()).toBeNull();
					expect(lit()).toEqual(['Mango']);
				});

				it('starts the line a level further in below a folder whose subfolders show', async () => {
					const view = await renderOver(() => button('Zebra'));
					await fireEvent.click(button('Show the subfolders of Zebra'));

					await view.rerender({ dragOver: { ...at(1, 'below'), dragged: FOLDERS } });

					expect(treeLine()!.closest('li')).toBe(treeRow('Zebra'));
					expect(treeLine()!.style.left).toBe('12px');
				});

				it('starts the line at the level of the folder below a folder whose subfolders are folded', async () => {
					const view = await renderOver(() => button('Zebra'));

					await view.rerender({ dragOver: { ...at(1, 'below'), dragged: FOLDERS } });

					expect(treeLine()!.style.left).toBe('0px');
				});

				it('sends loose files to All media, which lights up, and draws no line', async () => {
					const view = await renderOver(() => button('Mango'));

					await view.rerender({ dragOver: { ...at(3, 'above'), dragged: FILES } });

					expect(treeLine()).toBeNull();
					expect(lit()).toEqual(['All media']);
				});

				it('draws the line for the folder and lights up All media for the files that come with it', async () => {
					const view = await renderOver(() => button('Mango'));

					await view.rerender({ dragOver: { ...at(3, 'above'), dragged: BOTH } });

					expect(treeLine()).not.toBeNull();
					expect(lit()).toEqual(['All media']);
				});

				it('shows nothing at an edge while the host does not know what is dragged', async () => {
					const view = await renderOver(() => button('Mango'));

					await view.rerender({ dragOver: { ...at(3, 'above'), dragged: null } });

					expect(treeLine()).toBeNull();
					expect(lit()).toEqual([]);
				});

				it('shows no line over All media, which has no edges', async () => {
					const view = await renderOver(() => button('All media'));

					await view.rerender({ dragOver: { ...at(0, 'below'), dragged: FOLDERS } });

					expect(treeLine()).toBeNull();
					expect(lit()).toEqual(['All media']);
				});

				it('moves nothing in the window while the line shows', async () => {
					const view = await renderOver(() => button('Mango'));
					const snapshot = () => ({
						rows: [...document.querySelectorAll('[data-folder-tree] > li')].map((entry) => [
							entry,
							entry.className,
							entry.getAttribute('style')
						]),
						buttons: screen.getAllByRole('button').map((entry) => [entry, entry.className]),
						list: songList().outerHTML,
						status: document.querySelector('[data-library-status]')!.outerHTML
					});
					const before = snapshot();

					await view.rerender({ dragOver: { ...at(3, 'above'), dragged: FOLDERS } });

					const line = treeLine()!;
					expect(line).toHaveClass('absolute', 'pointer-events-none');
					expect(snapshot()).toEqual(before);
					expect(rowNames()).toEqual(['All media', 'Zebra', 'Apple', 'Mango']);
				});

				it('takes the line away when the drag ends', async () => {
					const view = await renderOver(() => button('Mango'));
					await view.rerender({ dragOver: { ...at(3, 'above'), dragged: FOLDERS } });

					await view.rerender({ dragOver: null });

					expect(treeLine()).toBeNull();
				});

				it('shows no line in the tree of another Library window', async () => {
					const view = await renderOver(() => button('Mango'));
					const otherTree = document.createElement('ul');
					otherTree.dataset.folderTree = '';
					document.elementFromPoint = vi.fn(() => otherTree);

					await view.rerender({ dragOver: { ...at(3, 'above'), dragged: FOLDERS } });

					expect(treeLine()).toBeNull();
				});

				it('adds a dropped folder as a top level folder above the folder at the line', async () => {
					const { host, dropFiles } = await renderOver(() => button('Mango'), {
						checkAdd: vi.fn<LibraryHost['checkAdd']>(async () => ({
							folders: [popFolder],
							hasSubfolders: false,
							files: [],
							skipped: [],
							clashes: []
						}))
					});

					dropFiles({ paths: [popFolder, file], ...at(3, 'above') });

					await vi.waitFor(() =>
						expect(host.add).toHaveBeenCalledExactlyOnceWith({
							paths: [popFolder, file],
							folderId: 'all-media',
							beforeEntryId: null,
							keepSubfolders: false,
							asFolders: true,
							folderLine: { beforeFolderId: 'mango' },
							choices: []
						})
					);
					expect(host.checkAdd).toHaveBeenCalledExactlyOnceWith('all-media', [popFolder, file]);
				});

				it('adds a dropped folder at the bottom of the top level from the bottom of the last folder', async () => {
					const { host, dropFiles } = await renderOver(() => button('Mango'), {
						checkAdd: vi.fn<LibraryHost['checkAdd']>(async () => ({
							folders: [popFolder],
							hasSubfolders: false,
							files: [],
							skipped: [],
							clashes: []
						}))
					});

					dropFiles({ paths: [popFolder], ...at(3, 'below') });

					await vi.waitFor(() =>
						expect(host.add).toHaveBeenCalledExactlyOnceWith(
							expect.objectContaining({
								folderId: 'all-media',
								folderLine: { beforeFolderId: null }
							})
						)
					);
				});

				describe('at a line between subfolders', () => {
					/** What the host says of the drop: the outermost folders and files, and what it refuses. */
					const checkOf = (check: Partial<Awaited<ReturnType<LibraryHost['checkAdd']>>>) =>
						vi.fn<LibraryHost['checkAdd']>(async () => ({
							folders: [],
							hasSubfolders: false,
							files: [],
							skipped: [],
							clashes: [],
							...check
						}));

					async function overAlpha(check: Parameters<typeof checkOf>[0]) {
						const view = await renderOver(() => button('Alpha'), {
							checkAdd: checkOf(check)
						});
						await fireEvent.click(button('Show the subfolders of Zebra'));
						return view;
					}

					it('adds the folder to the folder they are in, above the subfolder at the line', async () => {
						const { host, dropFiles } = await overAlpha({ folders: [popFolder] });

						dropFiles({ paths: [popFolder], ...at(3, 'above') });

						await vi.waitFor(() =>
							expect(host.add).toHaveBeenCalledExactlyOnceWith({
								paths: [popFolder],
								folderId: 'zebra',
								beforeEntryId: null,
								keepSubfolders: false,
								asFolders: true,
								folderLine: { beforeFolderId: 'alpha' },
								choices: []
							})
						);
						expect(host.checkAdd).toHaveBeenCalledExactlyOnceWith('zebra', [popFolder]);
					});

					it('sends the loose files that come with the folder to All media, not to the folder', async () => {
						const { host, dropFiles } = await overAlpha({ folders: [popFolder], files: [file] });

						dropFiles({ paths: [popFolder, file], ...at(3, 'above') });

						await vi.waitFor(() => expect(host.add).toHaveBeenCalledTimes(2));
						expect(host.add).toHaveBeenNthCalledWith(1, {
							paths: [popFolder],
							folderId: 'zebra',
							beforeEntryId: null,
							keepSubfolders: false,
							asFolders: true,
							folderLine: { beforeFolderId: 'alpha' },
							choices: []
						});
						expect(host.add).toHaveBeenNthCalledWith(2, {
							paths: [file],
							folderId: 'all-media',
							beforeEntryId: null,
							keepSubfolders: false,
							asFolders: false,
							folderLine: null,
							choices: []
						});
					});

					it('takes a path inside a dropped folder in once, with the folder, not as a loose file', async () => {
						const { host, dropFiles } = await overAlpha({
							folders: [popFolder],
							files: [file]
						});

						dropFiles({
							paths: [popFolder, `${popFolder}/Live`, `${popFolder}/a.mp3`, file],
							...at(3, 'above')
						});

						await vi.waitFor(() => expect(host.add).toHaveBeenCalledTimes(2));
						expect(host.add).toHaveBeenNthCalledWith(
							1,
							expect.objectContaining({ paths: [popFolder], folderId: 'zebra' })
						);
						expect(host.add).toHaveBeenNthCalledWith(
							2,
							expect.objectContaining({ paths: [file], folderId: 'all-media' })
						);
					});

					it('adds nothing to All media when every dropped path is in a dropped folder', async () => {
						const { host, dropFiles } = await overAlpha({ folders: [popFolder] });

						dropFiles({ paths: [popFolder, `${popFolder}/a.mp3`], ...at(3, 'above') });

						await vi.waitFor(() => expect(host.add).toHaveBeenCalledOnce());
						expect(host.add).toHaveBeenCalledWith(
							expect.objectContaining({ paths: [popFolder], folderId: 'zebra' })
						);
					});

					it('names a path the host refuses, which no add holds', async () => {
						const { host, dropFiles } = await overAlpha({
							folders: [popFolder],
							skipped: [{ path: '/music/gone.mp3', reason: 'notFound' }]
						});

						dropFiles({ paths: [popFolder, '/music/gone.mp3'], ...at(3, 'above') });

						await vi.waitFor(() =>
							expect(messages()).toHaveTextContent('There is nothing at /music/gone.mp3.')
						);
						expect(host.add).toHaveBeenCalledExactlyOnceWith(
							expect.objectContaining({ paths: [popFolder] })
						);
					});

					it('names the paths the host refuses for one reason in one toast, however many', async () => {
						const gonePaths = Array.from({ length: 300 }, (_, i) => `/music/gone-${i + 1}.mp3`);
						const { dropFiles } = await overAlpha({
							folders: [popFolder],
							skipped: gonePaths.map((path) => ({ path, reason: 'notFound' }))
						});

						dropFiles({ paths: [popFolder, ...gonePaths], ...at(3, 'above') });

						await vi.waitFor(() =>
							expect(openToasts()).toEqual([
								toastWith(
									'error',
									'There is nothing at 300 paths: /music/gone-1.mp3, /music/gone-2.mp3, /music/gone-3.mp3 and 297 more.'
								)
							])
						);
					});

					it('sends loose files dropped alone on a line to All media', async () => {
						const { host, dropFiles } = await overAlpha({ files: [file] });

						dropFiles({ paths: [file], ...at(3, 'above') });

						await vi.waitFor(() =>
							expect(host.add).toHaveBeenCalledExactlyOnceWith({
								paths: [file],
								folderId: 'all-media',
								beforeEntryId: null,
								keepSubfolders: false,
								asFolders: false,
								folderLine: null,
								choices: []
							})
						);
					});
				});
			});

			describe('folders of the tree dragged to a line', () => {
				const grabbed: Position = { x: 1, y: 1 };
				const pointAt = (grabbedElement: () => Element, overElement: () => Element) => {
					document.elementFromPoint = vi.fn((_x: number, y: number) =>
						y === grabbed.y ? grabbedElement() : overElement()
					);
				};

				/** Grabs the folder, and drags it to the part of a row. */
				async function drag(
					grab: string,
					overButton: string,
					over: Position,
					{ unfold, ...options }: RenderOptions & { unfold?: string } = {}
				) {
					const view = renderLibrary({
						folders: orderTree,
						startFolderId: 'mango',
						...options
					});
					await row(/Help!/);
					layOutTree();
					if (unfold) await fireEvent.click(button(`Show the subfolders of ${unfold}`));
					const pointer = dragBy('[data-folder-row]');
					pointAt(
						() => button(grab),
						() => button(overButton)
					);
					pointer.start(grabbed);
					pointer.move(over);
					await tick();
					return { ...view, pointer, over };
				}

				it('shows the line and moves the folder there, above the folder at the line', async () => {
					const { host, pointer, over } = await drag('Mango', 'Zebra', at(1, 'above'));

					expect(treeLine()!.closest('li')).toBe(treeRow('Zebra'));
					expect(lit()).toEqual([]);
					pointer.end(over);

					expect(host.moveFolder).toHaveBeenCalledExactlyOnceWith(
						'mango',
						null,
						{ beforeFolderId: 'zebra' },
						'refuse'
					);
				});

				it('moves a folder to the bottom of its level from the bottom of the last folder', async () => {
					const { host, pointer, over } = await drag('Apple', 'Mango', at(3, 'below'));

					pointer.end(over);

					expect(host.moveFolder).toHaveBeenCalledExactlyOnceWith(
						'apple',
						null,
						{ beforeFolderId: null },
						'refuse'
					);
				});

				it('moves a folder to the first place of the subfolders of a folder that shows them', async () => {
					const { host, pointer, over } = await drag('Mango', 'Zebra', at(1, 'below'), {
						unfold: 'Zebra'
					});

					expect(treeLine()!.style.left).toBe('12px');
					pointer.end(over);

					expect(host.moveFolder).toHaveBeenCalledExactlyOnceWith(
						'mango',
						'zebra',
						{ beforeFolderId: 'zulu' },
						'refuse'
					);
				});

				describe('at the bottom of the last subfolder of an unfolded folder', () => {
					/** On the bottom edge of Alpha, the last one in Zebra, at `x` from the left of its row. */
					const underAlpha = (x: number): Position => ({ ...at(3, 'below'), x });
					const AFTER_ALPHA = 40;
					const AFTER_ZEBRA = 20;

					it('shows the line after the folder of the level the pointer is at, and moves there', async () => {
						const { host, pointer } = await drag('Mango', 'Alpha', underAlpha(AFTER_ALPHA), {
							unfold: 'Zebra'
						});
						const names = rowNames();
						expect(treeLine()!.closest('li')).toBe(treeRow('Alpha'));
						expect(treeLine()!.style.left).toBe('12px');

						pointer.move(underAlpha(AFTER_ZEBRA));
						await tick();
						expect(treeLine()!.closest('li')).toBe(treeRow('Alpha'));
						expect(treeLine()!.style.left).toBe('0px');
						expect(rowNames()).toEqual(names);
						pointer.end(underAlpha(AFTER_ZEBRA));

						expect(host.moveFolder).toHaveBeenCalledExactlyOnceWith(
							'mango',
							null,
							{ beforeFolderId: 'apple' },
							'refuse'
						);
					});

					it('moves a folder behind the last subfolder from further right', async () => {
						const { host, pointer } = await drag('Mango', 'Alpha', underAlpha(AFTER_ALPHA), {
							unfold: 'Zebra'
						});

						pointer.end(underAlpha(AFTER_ALPHA));

						expect(host.moveFolder).toHaveBeenCalledExactlyOnceWith(
							'mango',
							'zebra',
							{ beforeFolderId: null },
							'refuse'
						);
					});

					it('takes the last subfolder itself out of the folder, to the line after it', async () => {
						const { host, pointer } = await drag('Alpha', 'Alpha', underAlpha(AFTER_ALPHA), {
							unfold: 'Zebra'
						});
						expect(treeLine()).toBeNull();

						pointer.move(underAlpha(AFTER_ZEBRA));
						await tick();
						expect(treeLine()!.style.left).toBe('0px');
						pointer.end(underAlpha(AFTER_ZEBRA));

						expect(host.moveFolder).toHaveBeenCalledExactlyOnceWith(
							'alpha',
							null,
							{ beforeFolderId: 'apple' },
							'refuse'
						);
					});

					it.each([
						['the folder that ends there', 'Zebra'],
						['the folder that comes after it', 'Apple']
					])('shows no line for %s, which is there already', async (_name, grab) => {
						const { host, pointer } = await drag(grab, 'Alpha', underAlpha(AFTER_ZEBRA), {
							unfold: 'Zebra'
						});

						expect(treeLine()).toBeNull();
						pointer.end(underAlpha(AFTER_ZEBRA));

						expect(host.moveFolder).not.toHaveBeenCalled();
					});

					it('leaves everything where it is when the drag is cancelled', async () => {
						const { host, pointer } = await drag('Mango', 'Alpha', underAlpha(AFTER_ZEBRA), {
							unfold: 'Zebra'
						});

						await fireEvent.keyDown(document.body, { key: 'Escape' });
						expect(treeLine()).toBeNull();
						pointer.end(underAlpha(AFTER_ZEBRA));

						expect(host.moveFolder).not.toHaveBeenCalled();
					});

					it('adds a folder from the file manager after the unfolded folder', async () => {
						const { host, dropFiles } = await renderOver(() => button('Alpha'), {
							checkAdd: vi.fn<LibraryHost['checkAdd']>(async () => ({
								folders: [popFolder],
								hasSubfolders: false,
								files: [],
								skipped: [],
								clashes: []
							}))
						});
						await fireEvent.click(button('Show the subfolders of Zebra'));

						dropFiles({ paths: [popFolder], ...underAlpha(AFTER_ZEBRA) });

						await vi.waitFor(() =>
							expect(host.add).toHaveBeenCalledExactlyOnceWith(
								expect.objectContaining({
									folderId: 'all-media',
									folderLine: { beforeFolderId: 'apple' }
								})
							)
						);
					});
				});

				it('says that Undo splits a merge again, when the name is taken at the line', async () => {
					const moveFolder = vi
						.fn<LibraryHost['moveFolder']>()
						.mockRejectedValueOnce({
							kind: 'folderNameTaken',
							name: 'Mango',
							newName: 'Mango (1)',
							canMerge: true
						})
						.mockResolvedValue('other');
					const { host, pointer, over } = await drag('Mango', 'Zebra', at(1, 'above'), {
						moveFolder
					});
					pointer.end(over);
					await vi.waitFor(() => expect(screen.getByRole('dialog')).toBeInTheDocument());

					expect(screen.getByRole('dialog')).toHaveTextContent(
						'You can split them again with Undo.'
					);
					await fireEvent.click(screen.getByRole('button', { name: 'Merge' }));

					expect(host.moveFolder).toHaveBeenLastCalledWith(
						'mango',
						null,
						{ beforeFolderId: 'zebra' },
						'merge'
					);
				});

				it('keeps the middle of a row as "into this folder"', async () => {
					const { host, pointer, over } = await drag('Mango', 'Apple', at(2, 'inside'));

					expect(treeLine()).toBeNull();
					expect(lit()).toEqual(['Apple']);
					pointer.end(over);

					expect(host.moveFolder).toHaveBeenCalledExactlyOnceWith('mango', 'apple', null, 'refuse');
				});

				it.each([
					['above itself', 'Apple', 'Apple', 2, 'above'],
					['below itself', 'Apple', 'Apple', 2, 'below'],
					['above the folder after it', 'Apple', 'Mango', 3, 'above'],
					['below the folder before it', 'Apple', 'Zebra', 1, 'below']
				] as const)(
					'shows no line and does nothing for a folder let go %s',
					async (_name, grab, overButton, index, part) => {
						const { host, pointer, over } = await drag(grab, overButton, at(index, part));

						expect(treeLine()).toBeNull();
						pointer.end(over);

						expect(host.moveFolder).not.toHaveBeenCalled();
					}
				);

				it('refuses a line inside the folder that is dragged', async () => {
					const { host, pointer, over } = await drag('Zebra', 'Alpha', at(3, 'above'), {
						unfold: 'Zebra'
					});

					expect(treeLine()).toBeNull();
					pointer.end(over);

					expect(host.moveFolder).not.toHaveBeenCalled();
				});

				it('moves a top level folder to the bottom of the top level from the empty part of the tree', async () => {
					const { host, pointer } = await drag('Apple', 'Apple', at(2, 'inside'));
					const tree = document.querySelector<HTMLElement>('[data-folder-tree]')!;
					pointAt(
						() => button('Apple'),
						() => tree
					);
					pointer.move({ x: 1, y: 300 });
					await tick();
					expect(tree).toHaveClass('ring-2');
					pointer.end({ x: 1, y: 300 });

					expect(host.moveFolder).toHaveBeenCalledExactlyOnceWith('apple', null, null, 'refuse');
				});

				it('does nothing for the last top level folder let go on the empty part of the tree', async () => {
					const { host, pointer } = await drag('Mango', 'Mango', at(3, 'inside'));
					const tree = document.querySelector<HTMLElement>('[data-folder-tree]')!;
					pointAt(
						() => button('Mango'),
						() => tree
					);
					pointer.move({ x: 1, y: 300 });
					await tick();
					expect(tree).not.toHaveClass('ring-2');
					pointer.end({ x: 1, y: 300 });

					expect(host.moveFolder).not.toHaveBeenCalled();
				});

				it('drags songs to the folder at the edge of its row, with no line', async () => {
					const { host } = await renderOver(() => button('Mango'), {
						startFolderId: 'apple'
					});
					const pointer = dragBy('[data-song-row]');
					pointer.start(onRow(0));
					pointer.move(at(3, 'above'));
					await tick();

					expect(treeLine()).toBeNull();
					expect(lit()).toEqual(['Mango']);
					pointer.end(at(3, 'above'));
					await tick();

					expect(host.moveTo).toHaveBeenCalledExactlyOnceWith('apple', [1], 'mango', null);
				});
			});
		});

		describe('files and folders from the file manager over the tree', () => {
			const popFolder = '/music/Pop';
			const file = '/music/a.mp3';
			const FILES = { files: true, folders: false };
			const FOLDERS = { files: false, folders: true };
			const BOTH = { files: true, folders: true };
			const tree = () => document.querySelector<HTMLElement>('[data-folder-tree]')!;
			const litUp = () =>
				[...document.querySelectorAll('[data-folder-tree] [data-highlighted]')].map((entry) =>
					entry.textContent!.trim()
				);
			/** What lights up: the folders in the tree, the tree itself, and the list of songs. */
			const targets = () => ({
				folders: litUp(),
				tree: tree().classList.contains('ring-2'),
				list: list().classList.contains('ring-2') || dropLine() !== null
			});
			const NOTHING = { folders: [], tree: false, list: false };

			/** The library with the pointer over the element, where the user drags or drops. */
			async function renderUnder(under: () => Element, options: RenderOptions = {}) {
				const view = renderLibrary({ folders: folderTree, startFolderId: 'jingles', ...options });
				await row(/Help!/);
				document.elementFromPoint = vi.fn(() => under());
				return view;
			}

			it.each([
				['files', FILES],
				['a folder', FOLDERS],
				['files and a folder', BOTH],
				['what is not known yet', null]
			])('lights up the folder under %s, and not the list', async (_name, dragged) => {
				const view = await renderUnder(() => button('Pop'));

				await view.rerender({ dragOver: { ...overTree, dragged } });

				expect(targets()).toEqual({ ...NOTHING, folders: ['Pop'] });
			});

			it.each([
				['a folder', FOLDERS, { ...NOTHING, tree: true }],
				['files', FILES, { ...NOTHING, folders: ['All media'] }],
				['files and a folder', BOTH, { ...NOTHING, folders: ['All media'], tree: true }],
				['what is not known yet', null, NOTHING],
				['what can not be read', { files: false, folders: false }, NOTHING]
			])(
				'shows where %s would go from the empty part of the tree',
				async (_name, dragged, expected) => {
					const view = await renderUnder(tree);

					await view.rerender({ dragOver: { ...overTree, dragged } });
					expect(targets()).toEqual(expected);

					await view.rerender({ dragOver: null });
					expect(targets()).toEqual(NOTHING);
				}
			);

			it('shows the target once the host knows what is dragged, without the pointer moving', async () => {
				const view = await renderUnder(tree);
				await view.rerender({ dragOver: { ...overTree, dragged: null } });

				await view.rerender({ dragOver: { ...overTree, dragged: FOLDERS } });

				expect(targets()).toEqual({ ...NOTHING, tree: true });
			});

			describe.each([
				['the "New folder" button', () => button('New folder')],
				['the gap around the "New folder" button', () => button('New folder').parentElement!]
			])('over %s, which counts as the empty part of the tree', (_spot, under) => {
				it.each([
					['a folder', FOLDERS, { ...NOTHING, tree: true }],
					['files', FILES, { ...NOTHING, folders: ['All media'] }],
					['files and a folder', BOTH, { ...NOTHING, folders: ['All media'], tree: true }],
					['what is not known yet', null, NOTHING]
				])('shows where %s would go, and not the list', async (_name, dragged, expected) => {
					const view = await renderUnder(under);

					await view.rerender({ dragOver: { ...overTree, dragged } });

					expect(targets()).toEqual(expected);
				});

				it('adds a dropped folder at the top level and loose files to All media, whatever folder is open', async () => {
					const { host, dropFiles } = await renderUnder(under, {
						checkAdd: vi.fn<LibraryHost['checkAdd']>(async () => ({
							folders: [popFolder],
							hasSubfolders: false,
							files: [],
							skipped: [],
							clashes: []
						}))
					});

					dropFiles({ paths: [popFolder, file], ...overTree });

					await vi.waitFor(() =>
						expect(host.add).toHaveBeenCalledExactlyOnceWith({
							paths: [popFolder, file],
							folderId: 'all-media',
							beforeEntryId: null,
							keepSubfolders: false,
							asFolders: true,
							folderLine: null,
							choices: []
						})
					);
					expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
				});
			});

			it('keeps the list as the target over the list', async () => {
				const view = await renderUnder(list);

				await view.rerender({ dragOver: { ...atLine(1), dragged: FOLDERS } });

				expect(targets()).toEqual({ ...NOTHING, list: true });
			});

			it('shows no target in the tree of another Library window', async () => {
				const view = await renderUnder(tree);
				const otherTree = document.createElement('ul');
				otherTree.dataset.folderTree = '';
				document.elementFromPoint = vi.fn(() => otherTree);

				await view.rerender({ dragOver: { ...overTree, dragged: BOTH } });

				expect(targets()).toEqual(NOTHING);
			});

			it('makes a dropped folder a subfolder of the folder under it, without a question when it has no subfolders', async () => {
				const { host, dropFiles } = await renderUnder(() => button('Pop'), {
					checkAdd: vi.fn<LibraryHost['checkAdd']>(async () => ({
						folders: [popFolder],
						hasSubfolders: false,
						files: [],
						skipped: [],
						clashes: []
					}))
				});

				dropFiles({ paths: [popFolder, file], ...overTree });

				await vi.waitFor(() =>
					expect(host.add).toHaveBeenCalledExactlyOnceWith({
						paths: [popFolder, file],
						folderId: 'pop',
						beforeEntryId: null,
						keepSubfolders: false,
						asFolders: true,
						folderLine: null,
						choices: []
					})
				);
				expect(host.checkAdd).toHaveBeenCalledExactlyOnceWith('pop', [popFolder, file]);
				expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			});

			it.each([
				['Pop', () => button('Pop'), 'pop', 'Add this folder to "Pop"?'],
				['the empty part', tree, 'all-media', 'Add this folder at the top level?']
			])(
				'asks about the subfolders of a folder dropped on %s, off at the start',
				async (_name, under, folderId, text) => {
					const { host, dropFiles } = await renderUnder(under, {
						checkAdd: vi.fn<LibraryHost['checkAdd']>(async () => ({
							folders: [showFolder],
							hasSubfolders: true,
							files: [],
							skipped: [],
							clashes: []
						}))
					});
					const request = {
						paths: [showFolder],
						folderId,
						beforeEntryId: null,
						folderLine: null,
						choices: []
					};

					dropFiles({ paths: [showFolder], ...overTree });
					await vi.waitFor(() => expect(dialog()).toHaveAccessibleName('Add a folder'));
					expect(dialog()).toHaveTextContent(text);
					expect(dialog()).toHaveTextContent(
						"If you don't keep the subfolders, their songs go into the folder you add."
					);
					const checkbox = screen.getByRole('checkbox', { name: 'Keep the subfolders as folders' });
					expect(checkbox).not.toBeChecked();
					await fireEvent.click(inDialog('Add'));
					expect(host.add).toHaveBeenLastCalledWith({
						...request,
						keepSubfolders: false,
						asFolders: true
					});

					dropFiles({ paths: [showFolder], ...overTree });
					await vi.waitFor(() => expect(dialog()).toBeInTheDocument());
					await fireEvent.click(screen.getByRole('checkbox'));
					await fireEvent.click(inDialog('Add'));
					expect(host.add).toHaveBeenLastCalledWith({
						...request,
						keepSubfolders: true,
						asFolders: true
					});

					dropFiles({ paths: [showFolder], ...overTree });
					await vi.waitFor(() => expect(dialog()).toBeInTheDocument());
					await fireEvent.click(inDialog('Cancel'));
					expect(host.add).toHaveBeenCalledTimes(2);
				}
			);

			it('asks about a taken name also when the subfolders are not kept, and when there are none', async () => {
				const check = {
					folders: [popFolder],
					files: [],
					skipped: [],
					clashes: [clash(popFolder, 'Pop')]
				};
				const checkAdd = vi
					.fn<LibraryHost['checkAdd']>()
					.mockResolvedValueOnce({ ...check, hasSubfolders: false })
					.mockResolvedValueOnce({ ...check, hasSubfolders: true })
					.mockResolvedValue({ ...check, hasSubfolders: false });
				const { host, dropFiles } = await renderUnder(tree, { checkAdd });
				const request = {
					paths: [popFolder],
					folderId: 'all-media',
					beforeEntryId: null,
					keepSubfolders: false,
					asFolders: true
				};

				dropFiles({ paths: [popFolder], ...overTree });
				await vi.waitFor(() => expect(dialog()).toHaveAccessibleName('This name is taken'));
				await fireEvent.click(inDialog('Merge'));
				expect(host.add).toHaveBeenLastCalledWith({
					...request,
					folderLine: null,
					choices: [{ path: popFolder, choice: { kind: 'merge' } }]
				});

				dropFiles({ paths: [popFolder], ...overTree });
				await vi.waitFor(() => expect(dialog()).toHaveAccessibleName('Add a folder'));
				await fireEvent.click(inDialog('Add'));
				await vi.waitFor(() => expect(dialog()).toHaveAccessibleName('This name is taken'));
				await fireEvent.click(inDialog('Use "Pop (1)"'));
				expect(host.add).toHaveBeenLastCalledWith({
					...request,
					folderLine: null,
					choices: [{ path: popFolder, choice: { kind: 'name', name: 'Pop (1)' } }]
				});

				dropFiles({ paths: [popFolder], ...overTree });
				await vi.waitFor(() => expect(dialog()).toBeInTheDocument());
				await fireEvent.click(inDialog('Cancel'));
				expect(host.add).toHaveBeenCalledTimes(2);
			});

			it('adds loose files from the empty part of the tree to All media, whatever folder is open', async () => {
				const { host, dropFiles } = await renderUnder(tree);

				dropFiles({ paths: [file], ...overTree });

				await vi.waitFor(() =>
					expect(host.add).toHaveBeenCalledExactlyOnceWith(
						expect.objectContaining({ paths: [file], folderId: 'all-media', choices: [] })
					)
				);
				expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			});

			it('still asks to add the songs of a folder on "All media", and in the list', async () => {
				const checkAdd = vi.fn<LibraryHost['checkAdd']>(async () => ({
					folders: [popFolder],
					hasSubfolders: false,
					files: [],
					skipped: [],
					clashes: [clash(popFolder, 'Pop')]
				}));
				const { host, dropFiles } = await renderUnder(() => button('All media'), { checkAdd });
				const request = {
					paths: [popFolder],
					beforeEntryId: null,
					keepSubfolders: false,
					asFolders: false,
					folderLine: null,
					choices: []
				};

				dropFiles({ paths: [popFolder], ...overTree });
				await vi.waitFor(() =>
					expect(dialog()).toHaveTextContent('Add the songs of this folder to "All media"?')
				);
				await fireEvent.click(inDialog('Add'));
				expect(host.add).toHaveBeenLastCalledWith({ ...request, folderId: 'all-media' });

				document.elementFromPoint = vi.fn(() => list());
				dropFiles({ paths: [popFolder], ...atLine(8) });
				await vi.waitFor(() =>
					expect(dialog()).toHaveTextContent('Add the songs of this folder to "Jingles"?')
				);
				await fireEvent.click(inDialog('Add'));
				expect(host.add).toHaveBeenLastCalledWith({ ...request, folderId: 'jingles' });
			});
		});

		describe('dragging', () => {
			it('moves songs to a folder in the tree, which lights up, and adds them with Ctrl', async () => {
				const { host } = renderLibrary({ folders: folderTree, startFolderId: 'pop' });
				await row(/Help!/);
				const pointer = dragBy('[data-song-row]');
				pointer.start(onRow(1));
				document.elementFromPoint = vi.fn(() => button('Show'));

				pointer.move(overTree);
				await tick();
				expect(treeRow('Show')).toHaveAttribute('data-highlighted');
				pointer.end(overTree);
				await tick();

				expect(treeRow('Show')).not.toHaveAttribute('data-highlighted');
				expect(host.moveTo).toHaveBeenCalledExactlyOnceWith('pop', [2], 'show', null);

				document.elementFromPoint = vi.fn(() => list());
				pointer.start(onRow(0));
				document.elementFromPoint = vi.fn(() => button('Show'));
				pointer.move(overTree);
				pointer.end(overTree, { ctrlKey: true });
				expect(host.addTo).toHaveBeenCalledExactlyOnceWith('pop', [1], 'show', null);
			});

			it('refuses songs on All media in the tree, and the songs of a folder in the list of All media', async () => {
				const { host } = renderLibrary({ folders: folderTree, startFolderId: 'pop' });
				await row(/Help!/);
				const pointer = dragBy('[data-song-row]');
				pointer.start(onRow(1));
				document.elementFromPoint = vi.fn(() => button('All media'));

				pointer.move(overTree);
				await tick();
				expect(treeRow('All media')).not.toHaveAttribute('data-highlighted');
				pointer.end(overTree);

				expect(host.moveTo).not.toHaveBeenCalled();
				expect(host.addTo).not.toHaveBeenCalled();
			});

			it('adds files from the file manager to the bottom of a folder in the tree, or of All media', async () => {
				const { host, dropFiles } = renderLibrary({ folders: folderTree });
				await row(/Help!/);

				document.elementFromPoint = vi.fn(() => button('Pop'));
				dropFiles({ paths: ['/music/a.mp3'], ...overTree });
				await vi.waitFor(() =>
					expect(host.add).toHaveBeenLastCalledWith(
						expect.objectContaining({ folderId: 'pop', beforeEntryId: null })
					)
				);
				document.elementFromPoint = vi.fn(() => button('All media'));
				dropFiles({ paths: ['/music/b.mp3'], ...overTree });
				await vi.waitFor(() =>
					expect(host.add).toHaveBeenLastCalledWith(
						expect.objectContaining({ folderId: 'all-media', beforeEntryId: null })
					)
				);
			});

			it('drags songs to the line in another Library window', async () => {
				const from = renderLibrary({ folders: folderTree, total: 10, first: [] });
				await screen.findByText('Song 0');
				const pointer = dragBy('[data-song-row]');
				const to = renderLibrary({
					folders: folderTree,
					startFolderId: 'pop',
					total: 10,
					first: []
				});
				await vi.waitFor(() => expect(screen.getAllByText('Song 0')).toHaveLength(2));
				const otherList = to.container.querySelector<HTMLElement>('[data-library-list]')!;

				pointer.start(onRow(1));
				document.elementFromPoint = vi.fn(() => otherList);
				pointer.move(atLine(3));
				await tick();
				expect(to.container.querySelector('[data-drop-line]')).toHaveStyle({
					top: `${3 * ROW_HEIGHT}px`
				});
				expect(from.container.querySelector('[data-drop-line]')).toBeNull();
				pointer.end(atLine(3));
				await tick();

				expect(to.container.querySelector('[data-drop-line]')).toBeNull();
				expect(from.host.moveTo).toHaveBeenCalledExactlyOnceWith('all-media', [2], 'pop', 3);
				expect(to.host.moveTo).not.toHaveBeenCalled();
			});

			/** Where a folder is grabbed, and where it is dragged to. */
			const grabbed: Position = { x: 1, y: 1 };
			const over: Position = { x: 1, y: 100 };
			const pointAt = (grabbedElement: () => Element, overElement: () => Element) => {
				document.elementFromPoint = vi.fn((_x: number, y: number) =>
					y === grabbed.y ? grabbedElement() : overElement()
				);
			};

			it('drags a folder into another folder, and never into a folder of its own', async () => {
				const { host } = renderLibrary({ folders: folderTree });
				await fireEvent.click(button('Show the subfolders of Show'));
				const pointer = dragBy('[data-folder-row]');
				pointAt(
					() => button('Show'),
					() => button('Jingles')
				);
				pointer.start(grabbed);

				pointer.move(over);
				await tick();
				expect(treeRow('Jingles')).not.toHaveAttribute('data-highlighted');
				pointAt(
					() => button('Show'),
					() => button('Pop')
				);
				pointer.move(over);
				await tick();
				expect(treeRow('Pop')).toHaveAttribute('data-highlighted');
				pointer.end(over);

				expect(host.moveFolder).toHaveBeenCalledExactlyOnceWith('show', 'pop', null, 'refuse');
			});

			describe('the keys while a folder is dragged', () => {
				const KEYS = [
					['Ctrl+A', { key: 'a', ctrlKey: true }],
					['Ctrl+Z', { key: 'z', ctrlKey: true }],
					['Down', { key: 'ArrowDown' }],
					['Alt+Down', { key: 'ArrowDown', altKey: true }]
				] as const;
				const pressedNames = () =>
					screen
						.queryAllByRole('button', { pressed: true })
						.map((pressed) => pressed.textContent!.trim());

				/** Song 3 is selected, and the folder Show is dragged over Pop. */
				async function startFolderDrag() {
					const view = renderLibrary({
						folders: folderTree,
						total: 10,
						first: [],
						canUndoSort: true
					});
					await fireEvent.click(await screen.findByRole('button', { name: 'Song 3' }));
					const pointer = dragBy('[data-folder-row]');
					pointAt(
						() => button('Show'),
						() => button('Pop')
					);
					pointer.start(grabbed);
					pointer.move(over);
					await tick();
					return { ...view, pointer };
				}

				it.each(KEYS)('leaves %s alone until the drop', async (_name, key) => {
					const { host, pointer } = await startFolderDrag();

					await fireEvent.keyDown(document.body, key);

					await tick();
					expect(pressedNames()).toEqual(['Song 3']);
					expect(host.move).not.toHaveBeenCalled();
					expect(host.undoSort).not.toHaveBeenCalled();
					pointer.end(over);
				});

				it.each([
					['Ctrl+A', { key: 'a', ctrlKey: true }],
					['Cmd+A', { key: 'a', metaKey: true }]
				] as const)('keeps %s from selecting the text of the page', async (_name, key) => {
					const { pointer } = await startFolderDrag();

					expect(await fireEvent.keyDown(document.body, key)).toBe(false);
					pointer.end(over);
				});

				it('keeps the keys that scroll from scrolling the list under the dragged folder', async () => {
					const { pointer } = await startFolderDrag();

					expect(await fireEvent.keyDown(document.body, { key: 'PageDown' })).toBe(false);
					expect(await fireEvent.keyDown(document.body, { key: 'Tab' })).toBe(true);
					pointer.end(over);
				});

				it('takes the keys again right after the drop', async () => {
					const { pointer } = await startFolderDrag();
					pointer.end(over);

					await fireEvent.keyDown(document.body, { key: 'a', ctrlKey: true });

					await vi.waitFor(() => expect(pressedNames()).toHaveLength(10));
				});
			});

			it.each([
				['below the folders', () => document.querySelector('[data-folder-tree]')!],
				['on the "New folder" button', () => button('New folder')],
				['next to the "New folder" button', () => button('New folder').parentElement!]
			])('drags a folder to the top level by letting it go %s', async (_spot, under) => {
				const { host } = renderLibrary({ folders: folderTree });
				await fireEvent.click(button('Show the subfolders of Show'));
				const pointer = dragBy('[data-folder-row]');
				pointAt(() => button('Jingles'), under);
				pointer.start(grabbed);

				pointer.move(over);
				await tick();
				expect(document.querySelector('[data-folder-tree]')).toHaveClass('ring-2');
				pointer.end(over);

				expect(host.moveFolder).toHaveBeenCalledExactlyOnceWith('jingles', null, null, 'refuse');
			});

			it('puts no song in a folder when it is let go on the "New folder" button', async () => {
				const { host } = renderLibrary({ folders: folderTree, startFolderId: 'jingles' });
				await screen.findByRole('button', { name: /Help!/ });
				const pointer = dragBy('[data-song-row]');
				document.elementFromPoint = vi.fn(() => button('New folder'));
				pointer.start(onRow(0));

				pointer.move(overTree);
				await tick();
				expect(document.querySelector('[data-highlighted]')).toBeNull();
				expect(document.querySelector('[data-folder-tree]')).not.toHaveClass('ring-2');
				pointer.end(overTree);

				expect(host.moveTo).not.toHaveBeenCalled();
				expect(host.addTo).not.toHaveBeenCalled();
			});
		});
	});
});

describe('Library in the compact view', () => {
	const COMPACT = COMPACT_ROW_HEIGHT;
	const rowOf = (title: string | RegExp) => screen.getByText(title).closest('li')!;
	const songRow = (index: number) => screen.findByRole('button', { name: `Song ${index}` });
	const selectedTitles = () =>
		screen
			.queryAllByRole('button', { pressed: true })
			.map((selected) => selected.textContent!.trim());
	/** The pointer drag the list asked interact.js for, driven by hand. */
	function dragBy(allowFrom: string) {
		const { listeners } = [...interactable.draggable.mock.calls]
			.reverse()
			.find(([options]: { allowFrom: string }[]) => options.allowFrom === allowFrom)![0];
		const interaction = { stop: vi.fn() };
		return {
			start: (at: Position) => listeners.start({ clientX0: at.x, clientY0: at.y, interaction }),
			move: (at: Position) => listeners.move({ client: at, interaction }),
			end: (at: Position, keys: { ctrlKey?: boolean } = {}) =>
				listeners.end({ client: at, interaction, ...keys })
		};
	}
	/** Where the cursor is in the lower half of `index` at the compact height. */
	const onRow = (index: number, scrolled = 0): Position => ({
		x: LIST_LEFT + 20,
		y: LIST_TOP + index * COMPACT + 10 - scrolled
	});
	const atLine = (line: number, scrolled = 0): Position => ({
		x: LIST_LEFT + 20,
		y: LIST_TOP + line * COMPACT - scrolled
	});

	beforeEach(() => {
		interactable.styleCursor.mockReturnValue(interactable);
		interactable.draggable.mockReturnValue(interactable);
	});

	describe('the rows', () => {
		it('stays the normal view without the setting, with rows of 44 px and a second line', async () => {
			renderLibrary();
			await row(/Help!/);

			expect(rowOf('Help!')).toHaveStyle({ top: '0px', height: `${ROW_HEIGHT}px` });
			expect(rowOf('So What')).toHaveStyle({ top: `${ROW_HEIGHT}px`, height: `${ROW_HEIGHT}px` });
			expect(screen.getByText('The Beatles · Help!')).toBeInTheDocument();
			expect(songList()).toHaveStyle({ height: `${LIST_HEIGHT}px` });
		});

		it('makes a row 24 px high, with the title, then the artist in the muted colour, then the length, on one line', async () => {
			renderLibrary({ compact: true });
			const helpRow = await row(/Help!/);

			expect(rowOf('Help!')).toHaveStyle({ top: '0px', height: `${COMPACT}px` });
			expect(rowOf('So What')).toHaveStyle({ top: `${COMPACT}px`, height: `${COMPACT}px` });
			const title = within(helpRow).getByText('Help!');
			const artist = within(helpRow).getByText('The Beatles');
			const length = within(helpRow).getByText('2:21');
			expect(title.compareDocumentPosition(artist)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
			expect(artist.compareDocumentPosition(length)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
			expect(artist).toHaveClass('text-primary-300');
			expect(title).not.toHaveClass('text-primary-300');
			expect(helpRow.querySelector('.flex-col')).toBeNull();
			expect(screen.queryByText(/Help! ·|· Help!/)).not.toBeInTheDocument();
			expect(helpRow).not.toHaveTextContent('The Beatles · ');
		});

		it('leaves the album out, also for a song with an album only', async () => {
			renderLibrary({ compact: true, first: [item(0, { title: 'Alone', album: 'The Album' })] });
			const alone = await row(/Alone/);

			expect(alone).not.toHaveTextContent('The Album');
			expect(rowOf('Alone')).toHaveStyle({ height: `${COMPACT}px` });
		});

		it('cuts long titles and artists off in the row instead of wrapping them', async () => {
			renderLibrary({
				compact: true,
				first: [item(0, { title: 'T'.repeat(300), artist: 'A'.repeat(300), durationSec: 61 })]
			});
			const longRow = await row(/TTT/);

			expect(within(longRow).getByText('T'.repeat(300))).toHaveClass('truncate');
			expect(within(longRow).getByText('A'.repeat(300))).toHaveClass('truncate');
			expect(within(longRow).getByText('1:01')).toHaveClass('shrink-0');
			expect(longRow.closest('li')).toHaveStyle({ height: `${COMPACT}px` });
		});

		it('lets a long title and a long artist both be cut off, with the artist giving way first but never below a width of its own', async () => {
			renderLibrary({
				compact: true,
				first: [
					item(0, { title: 'T'.repeat(300), artist: 'A'.repeat(300) }),
					item(1, { title: 'U'.repeat(300) })
				]
			});
			const withArtist = within(await row(/TTT/));

			const title = withArtist.getByText('T'.repeat(300));
			expect(title).toHaveClass('truncate');
			expect(title).not.toHaveClass('shrink-0');
			const artist = withArtist.getByText('A'.repeat(300));
			expect(artist).toHaveClass('truncate', 'min-w-[min(3rem,35%)]', 'shrink-2');
			expect(within(await row(/UUU/)).getByText('U'.repeat(300))).toHaveClass('truncate');
		});

		it('draws more rows in the same list, and sizes the list to them', async () => {
			const normal = renderLibrary({ total: 100_000, first: [] });
			await screen.findByText('Song 0');
			const normalCount = within(songList()).getAllByRole('listitem').length;
			normal.unmount();

			renderLibrary({ total: 100_000, first: [], compact: true });
			await screen.findByText('Song 0');

			const count = within(songList()).getAllByRole('listitem').length;
			expect(count).toBeGreaterThan(normalCount);
			expect(count).toBeLessThanOrEqual(LIST_HEIGHT / COMPACT + 12);
			expect(songList()).toHaveStyle({ height: `${100_000 * COMPACT}px` });
			expect(screen.getByText('Song 18')).toBeInTheDocument();
		});

		it('asks for the page of the rows in view when the list scrolls, at the compact height', async () => {
			const { host } = renderLibrary({ total: 1_000, first: [], compact: true });
			await screen.findByText('Song 0');

			await scrollTo(450 * COMPACT);

			expect(await screen.findByText('Song 450')).toBeInTheDocument();
			expect(vi.mocked(host.page).mock.calls.map(([, , offset]) => offset)).toEqual([0, 400]);
			expect(rowOf('Song 450')).toHaveStyle({ top: `${450 * COMPACT}px` });
			expect(screen.queryByText('Song 0')).not.toBeInTheDocument();
		});

		it('checks the files of the songs in view, which are more of them', async () => {
			const { host } = renderLibrary({ total: 1_000, first: [], compact: true });
			await screen.findByText('Song 0');

			await vi.waitFor(() => expect(host.checkFiles).toHaveBeenCalledTimes(1));
			const inView = Array.from(
				{ length: Math.ceil(LIST_HEIGHT / COMPACT) + 6 },
				(_, index) => `song-${index}`
			);
			expect(host.checkFiles).toHaveBeenCalledWith(inView);
		});

		it('keeps the colour of the artist and the error icon readable on the dark background', async () => {
			renderLibrary({
				compact: true,
				first: [item(0, { title: 'Gone', artist: 'Someone', missing: true })]
			});
			const gone = await row(/Gone/);

			expect(within(gone).getByText('Someone')).toHaveClass('text-primary-300');
			expect(
				within(gone).getByRole('img', { name: "This file can't be found or read." })
			).toHaveClass('text-danger-400');
		});
	});

	describe('selecting and the keys', () => {
		it('selects with a click, adds and takes out with Ctrl or Cmd, and selects a range with Shift', async () => {
			renderLibrary({ total: 10, first: [], compact: true });
			await fireEvent.click(await songRow(2));
			expect(selectedTitles()).toEqual(['Song 2']);

			await fireEvent.click(await songRow(4), { ctrlKey: true });
			await fireEvent.click(await songRow(6), { metaKey: true });
			expect(selectedTitles()).toEqual(['Song 2', 'Song 4', 'Song 6']);
			await fireEvent.click(await songRow(4), { ctrlKey: true });
			expect(selectedTitles()).toEqual(['Song 2', 'Song 6']);

			await fireEvent.click(await songRow(3));
			await fireEvent.click(await songRow(5), { shiftKey: true });
			expect(selectedTitles()).toEqual(['Song 3', 'Song 4', 'Song 5']);
		});

		it('goes on with the arrow keys from the song that was clicked, and scrolls to a song out of view', async () => {
			renderLibrary({ total: 100, first: [], compact: true });
			await fireEvent.click(await songRow(3));
			await scrollTo(30 * COMPACT);

			await fireEvent.keyDown(document.body, { key: 'ArrowDown' });

			await vi.waitFor(() => expect(selectedTitles()).toEqual(['Song 4']));
			await vi.waitFor(() => expect(list().scrollTop).toBe(4 * COMPACT));
			await vi.waitFor(async () => expect(await songRow(4)).toHaveFocus());
		});

		it('moves a selected song down with Alt and the arrow, and scrolls when it reaches the bottom of the view', async () => {
			const { host } = renderLibrary({ total: 100, first: [], compact: true });
			const lastInView = Math.floor(LIST_HEIGHT / COMPACT) - 1;
			await fireEvent.click(await songRow(lastInView));

			await fireEvent.keyDown(await songRow(lastInView), { key: 'ArrowDown', altKey: true });
			await pause();

			expect(host.move).toHaveBeenCalledExactlyOnceWith(
				'all-media',
				[lastInView + 1],
				lastInView + 2
			);
			await vi.waitFor(() =>
				expect(list().scrollTop).toBe((lastInView + 2) * COMPACT - LIST_HEIGHT)
			);
		});

		it('moves a selected song up with Alt and the arrow, and scrolls up to it', async () => {
			renderLibrary({ total: 100, first: [], compact: true });
			await scrollTo(10 * COMPACT);
			await fireEvent.click(await songRow(10));

			await fireEvent.keyDown(await songRow(10), { key: 'ArrowUp', altKey: true });
			await pause();

			await vi.waitFor(() => expect(list().scrollTop).toBe(9 * COMPACT));
		});

		it('loads the song with a double click and with Enter', async () => {
			const { host } = renderLibrary({ compact: true });

			await fireEvent.dblClick(await row(/So What/));
			await fireEvent.keyDown(await row(/Help!/), { key: 'Enter' });

			expect(host.loadSong).toHaveBeenNthCalledWith(1, 'song-1');
			expect(host.loadSong).toHaveBeenNthCalledWith(2, 'song-0');
		});
	});

	describe('the menus', () => {
		const menu = () => screen.getByRole('menu', { name: 'Menu' });

		it('opens the menu of a row where it is clicked', async () => {
			renderLibrary({ compact: true });

			await fireEvent.contextMenu(await row(/So What/), { clientX: 50, clientY: 70 });

			expect(menu()).toHaveStyle({ left: '50px', top: '70px' });
			expect(within(menu()).getByRole('menuitem', { name: 'Copy' })).toBeInTheDocument();
			expect(
				within(menu()).getByRole('menuitem', { name: 'Remove from the library' })
			).toBeInTheDocument();
		});

		it('opens the menu of the list where it is clicked, and from the menu key below the row', async () => {
			renderLibrary({ compact: true });
			const soWhatRow = await row(/So What/);
			await fireEvent.contextMenu(list(), { clientX: 20, clientY: 400 });
			expect(menu()).toHaveStyle({ left: '20px', top: '400px' });
			await fireEvent.keyDown(within(menu()).getByRole('menuitem', { name: 'Select all' }), {
				key: 'Escape'
			});

			soWhatRow.focus();
			await fireEvent.keyDown(soWhatRow, { key: 'ContextMenu' });

			expect(within(menu()).getByRole('menuitem', { name: 'Copy' })).toHaveFocus();
		});
	});

	describe('dragging', () => {
		it('drags the row under the pointer, which is a row of 24 px', async () => {
			const { host } = renderLibrary({ total: 10, first: [], compact: true });
			await screen.findByText('Song 0');
			const pointer = dragBy('[data-song-row]');

			pointer.start(onRow(3));
			pointer.move(onRow(7));
			pointer.end(atLine(8));

			expect(host.move).toHaveBeenCalledExactlyOnceWith('all-media', [4], 8);
		});

		it('drags the rows of the selection together, and dims them as in the normal view', async () => {
			const { host } = renderLibrary({ total: 10, first: [], compact: true });
			await fireEvent.click(await songRow(1));
			await fireEvent.click(await songRow(6), { ctrlKey: true });
			const pointer = dragBy('[data-song-row]');

			pointer.start(onRow(6));
			pointer.move(onRow(8));

			await vi.waitFor(() => expect(rowOf('Song 1').querySelector('.opacity-50')).not.toBeNull());
			expect(rowOf('Song 6').querySelector('.opacity-50')).not.toBeNull();
			expect(rowOf('Song 2').querySelector('.opacity-50')).toBeNull();
			pointer.end(atLine(9));
			expect(host.move).toHaveBeenCalledOnce();
			expect([...vi.mocked(host.move).mock.calls[0][1]].sort()).toEqual([2, 7]);
			expect(vi.mocked(host.move).mock.calls[0][2]).toBe(9);
		});

		it('draws the insert line between two rows at the compact height, also when the list is scrolled', async () => {
			renderLibrary({ total: 1_000, first: [], compact: true });
			await screen.findByText('Song 0');
			const pointer = dragBy('[data-song-row]');
			pointer.start(onRow(1));

			pointer.move(atLine(4));
			await vi.waitFor(() => expect(dropLine()).toHaveStyle({ top: `${4 * COMPACT}px` }));
			await scrollTo(100 * COMPACT);
			pointer.move(atLine(103, 100 * COMPACT));

			await vi.waitFor(() => expect(dropLine()).toHaveStyle({ top: `${103 * COMPACT}px` }));
			pointer.end(atLine(103, 100 * COMPACT));
			await vi.waitFor(() => expect(dropLine()).toBeNull());
		});

		it('draws the line of files from the file manager at the compact height', async () => {
			const view = renderLibrary({ total: 10, first: [], compact: true, dragOver: atLine(3) });
			await screen.findByText('Song 0');
			expect(dropLine()).toHaveStyle({ top: `${3 * COMPACT}px` });

			await view.rerender({ dragOver: atLine(15) });
			expect(dropLine()).toHaveStyle({ top: `${10 * COMPACT}px` });
		});

		it('lands a song dragged onto a folder of the tree on that folder', async () => {
			const folders: FolderNode[] = [
				{ id: 'show', name: 'Show', children: [] },
				{ id: 'pop', name: 'Pop', children: [] }
			];
			const { host } = renderLibrary({ folders, startFolderId: 'pop', compact: true });
			await row(/Help!/);
			const pointer = dragBy('[data-song-row]');
			pointer.start(onRow(1));
			document.elementFromPoint = vi.fn(() => button('Show'));

			pointer.move({ x: 1, y: 1 });
			await tick();
			expect(button('Show').closest('li')).toHaveAttribute('data-highlighted');
			pointer.end({ x: 1, y: 1 });
			await tick();

			expect(host.moveTo).toHaveBeenCalledExactlyOnceWith('pop', [2], 'show', null);
		});

		it('keeps the rows of the folder tree at 28 px', async () => {
			renderLibrary({ folders: [{ id: 'show', name: 'Show', children: [] }], compact: true });
			await row(/Help!/);

			expect(button('Show').closest('[data-folder-id]')).toHaveClass('h-7');
		});
	});

	describe('missing songs', () => {
		it('greys a missing song out with the error icon and its explanation, in a row that stays 24 px', async () => {
			renderLibrary({
				compact: true,
				first: [item(0, { title: 'Gone', artist: 'Someone', missing: true }), soWhat]
			});
			const gone = await row(/Gone/);

			expect(
				within(gone).getByRole('img', { name: "This file can't be found or read." })
			).toBeInTheDocument();
			expect(gone).toHaveAttribute(
				'title',
				expect.stringContaining("This file can't be found or read.")
			);
			expect(gone.querySelector('.opacity-50')).not.toBeNull();
			expect(rowOf('Gone')).toHaveStyle({ top: '0px', height: `${COMPACT}px` });
			expect(rowOf('So What')).toHaveStyle({ top: `${COMPACT}px`, height: `${COMPACT}px` });
		});
	});

	describe('switching', () => {
		const renderScrolled = async (compact: boolean, scrolledRows = 450) => {
			const view = renderLibrary({ total: 1_000, first: [], compact });
			await screen.findByText('Song 0');
			await scrollTo(scrolledRows * rowHeightFor(compact));
			await screen.findByText(`Song ${scrolledRows}`);
			return view;
		};
		const rowHeightFor = (compact: boolean) => (compact ? COMPACT : ROW_HEIGHT);

		it('keeps the song at the top of the list on the switch to the compact view, and back', async () => {
			const view = await renderScrolled(false);
			expect(list().scrollTop).toBe(450 * ROW_HEIGHT);

			await view.rerender({ compact: true });
			await vi.waitFor(() => expect(list().scrollTop).toBe(450 * COMPACT));
			expect(rowOf('Song 450')).toHaveStyle({ top: `${450 * COMPACT}px`, height: `${COMPACT}px` });

			await view.rerender({ compact: false });
			await vi.waitFor(() => expect(list().scrollTop).toBe(450 * ROW_HEIGHT));
			expect(rowOf('Song 450')).toHaveStyle({
				top: `${450 * ROW_HEIGHT}px`,
				height: `${ROW_HEIGHT}px`
			});
		});

		it('asks for no page far from the rows in view while it switches, and does not jump to the start', async () => {
			const view = await renderScrolled(false, 900);
			const page = vi.mocked(view.host.page);
			const asked = page.mock.calls.length;

			await view.rerender({ compact: true });
			await vi.waitFor(() => expect(list().scrollTop).toBe(900 * COMPACT));
			await pause();

			expect(page.mock.calls.slice(asked).map(([, , offset]) => offset)).toEqual([]);
			expect(screen.getByText('Song 900')).toBeInTheDocument();
			expect(screen.queryByText('Song 0')).not.toBeInTheDocument();
		});

		it('keeps a row that is part way out of view by the same part of its height', async () => {
			const view = renderLibrary({ total: 1_000, first: [] });
			await screen.findByText('Song 0');
			await scrollTo(450 * ROW_HEIGHT + 22);

			await view.rerender({ compact: true });

			await vi.waitFor(() => expect(list().scrollTop).toBe(450 * COMPACT + 12));
		});

		it('keeps the selection and the focused row', async () => {
			const view = renderLibrary({ total: 100, first: [] });
			await fireEvent.click(await songRow(3));
			await fireEvent.click(await songRow(5), { ctrlKey: true });
			(await songRow(5)).focus();

			await view.rerender({ compact: true });

			expect(selectedTitles()).toEqual(['Song 3', 'Song 5']);
			expect(await songRow(5)).toHaveFocus();
			expect(list().scrollTop).toBe(0);
			await view.rerender({ compact: false });
			expect(selectedTitles()).toEqual(['Song 3', 'Song 5']);
			expect(await songRow(5)).toHaveFocus();
		});

		it('lets the arrow keys go on from the last song after the switch, when no song has the focus', async () => {
			const view = renderLibrary({ total: 100, first: [] });
			await fireEvent.click(await songRow(3));

			await view.rerender({ compact: true });
			await fireEvent.keyDown(document.body, { key: 'ArrowDown' });

			await vi.waitFor(() => expect(selectedTitles()).toEqual(['Song 4']));
		});

		it('redraws the rows while songs are added, with the progress line and the buttons where they were', async () => {
			const view = renderLibrary({ total: 100, first: [], imports: [importing()] });
			await screen.findByText('Song 0');
			const statusBefore = document.querySelector('[data-library-status]');
			const textBefore = statusBefore?.textContent;

			await view.rerender({ compact: true });

			expect(rowOf('Song 1')).toHaveStyle({ top: `${COMPACT}px`, height: `${COMPACT}px` });
			expect(document.querySelector('[data-library-status]')).toBe(statusBefore);
			expect(statusBefore?.textContent).toBe(textBefore);
			expect(button('Stop')).toBeInTheDocument();
		});
	});

	describe('nothing jumps', () => {
		const structure = () => ({
			toolbar: screen.getByRole('searchbox').parentElement,
			list: list(),
			status: document.querySelector('[data-library-status]')
		});
		const places = (titles: string[]) =>
			titles.map((title) => {
				const li = rowOf(title);
				return { top: li.style.top, height: li.style.height, className: li.className };
			});

		it('keeps every row at 24 px and in its place when the error icon, the artist and the length come and go', async () => {
			let songs = [
				item(0, { title: 'Plain' }),
				item(1, { title: 'Target' }),
				item(2, { title: 'Other', artist: 'Someone', durationSec: 200 })
			];
			const view = renderLibrary({
				compact: true,
				total: 3,
				page: vi.fn<LibraryHost['page']>(async (_folderId, _text, offset) =>
					pageAt(offset, 3, songs)
				)
			});
			await row(/Target/);
			const rowsBefore = places(['Plain', 'Target', 'Other']);
			const before = structure();
			const classesBefore = Object.values(before).map((element) => element?.className);
			const targetBefore = rowOf('Target');

			let revision = 1;
			for (const target of [
				item(1, { title: 'Target', artist: 'A very long artist name '.repeat(20) }),
				item(1, { title: 'Target', durationSec: 12_345 }),
				item(1, { title: 'Target', artist: 'Someone', durationSec: 61, missing: true }),
				item(1, { title: 'Target', missing: true }),
				item(1, { title: 'Target' })
			]) {
				songs = [songs[0], target, songs[2]];
				await refreshList(view, ++revision);
				await row(/Target/);
				const after = structure();
				expect(Object.values(after)).toEqual(Object.values(before));
				expect(Object.values(after).map((element) => element?.className)).toEqual(classesBefore);
				expect(rowOf('Target')).toBe(targetBefore);
				expect(places(['Plain', 'Target', 'Other'])).toEqual(rowsBefore);
			}
			expect(rowsBefore.map(({ height }) => height)).toEqual(['24px', '24px', '24px']);
		});

		it('keeps the search box, the buttons, the list and the status where they are on the switch', async () => {
			const view = renderLibrary();
			await row(/Help!/);
			const before = structure();
			const classesBefore = Object.values(before).map((element) => element?.className);

			await view.rerender({ compact: true });

			const after = structure();
			expect(Object.values(after)).toEqual(Object.values(before));
			expect(Object.values(after).map((element) => element?.className)).toEqual(classesBefore);
		});
	});
});
