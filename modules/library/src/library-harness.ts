// Shared by the Library specs. Importing it also mocks interact.js and sets up what jsdom lacks.
import type { ModuleToast, ShowToast } from '@streamline/components';
import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { afterEach, beforeEach, expect, vi } from 'vitest';
import type { FolderNode } from './folder-tree';
import type { FolderChange, SongChange } from './library-state';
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
	UndoneSongs
} from './types';

const { interactable, interact } = vi.hoisted(() => {
	const interactable = { styleCursor: vi.fn(), draggable: vi.fn(), unset: vi.fn() };
	interactable.styleCursor.mockReturnValue(interactable);
	interactable.draggable.mockReturnValue(interactable);
	return { interactable, interact: vi.fn(() => interactable) };
});

vi.mock('interactjs', () => ({ default: interact }));
export { interactable };

export const ROW_HEIGHT = 44;
export const COMPACT_ROW_HEIGHT = 24;
export const LIST_HEIGHT = 440;
export const LIST_TOP = 100;
export const LIST_LEFT = 10;
export const LIST_WIDTH = 300;

export const item = (index: number, extra: Partial<LibraryItem> = {}): LibraryItem => ({
	entryId: index + 1,
	songId: `song-${index}`,
	title: `Song ${index}`,
	path: `/music/${index}.mp3`,
	missing: false,
	...extra
});

export const help = item(0, {
	title: 'Help!',
	artist: 'The Beatles',
	album: 'Help!',
	durationSec: 141
});
export const soWhat = item(1, { title: 'So What', artist: 'Miles Davis' });

/** The page of a list of `total` items that starts at `offset`, with `first` as its first items. */
export const pageAt = (offset: number, total: number, first: LibraryItem[] = []): ItemPage => ({
	items: Array.from({ length: Math.max(0, Math.min(200, total - offset)) }, (_, index) =>
		offset + index < first.length ? first[offset + index] : item(offset + index)
	),
	total
});

export const importing = (extra: Partial<ImportProgress> = {}): ImportProgress => ({
	id: 1,
	state: 'adding',
	total: 3_000,
	done: 1_200,
	alreadyThere: 0,
	unreadable: [],
	...extra
});

export const undone = (extra: Partial<UndoneSongs> = {}): UndoneSongs => ({
	missing: 0,
	leftFolderIds: [],
	stayingSongs: 0,
	stayingFolders: [],
	...extra
});

export type RenderOptions = {
	total?: number;
	first?: LibraryItem[];
	imports?: ImportProgress[];
	canUndoSort?: boolean;
	undoableFolders?: FolderChange | null;
	undoableSongs?: SongChange | null;
	folders?: FolderNode[];
	askBeforeRemoving?: boolean;
	startFolderId?: string;
	dragOver?: DragOver | null;
	compact?: boolean;
} & Partial<LibraryHost>;

export function renderLibrary({
	total = 2,
	first = [help, soWhat],
	imports = [],
	canUndoSort = false,
	undoableFolders = null,
	undoableSongs = null,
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
		moveByKeys: vi.fn<LibraryHost['moveByKeys']>(async () => null),
		sort: vi.fn<LibraryHost['sort']>(async () => null),
		shuffle: vi.fn<LibraryHost['shuffle']>(async () => null),
		copy: vi.fn<LibraryHost['copy']>(async () => null),
		undoSort: vi.fn<LibraryHost['undoSort']>(async () => null),
		undoSongs: vi.fn<LibraryHost['undoSongs']>(async () => undone()),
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
		undoSongs: undoableSongs,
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

export const button = (name: string) => screen.getByRole('button', { name });
export const row = (title: RegExp) => screen.findByRole('button', { name: title });
export const list = () => document.querySelector<HTMLElement>('[data-library-list]')!;
export const songList = () => screen.getByRole('list', { name: 'Songs' });
/** The pointer drag the song list asked interact.js for. */
export const songDrag = () =>
	[...interactable.draggable.mock.calls]
		.reverse()
		.find(([options]: { allowFrom: string }[]) => options.allowFrom === '[data-song-row]')![0];
export const dropLine = () => document.querySelector('[data-drop-line]');

/** The toasts the library showed in its window, each with whether it was closed since. */
export let shownToasts: (ModuleToast & { closed: boolean })[] = [];
export const showToast = vi.fn<ShowToast>((toast) => {
	const shown = { ...toast, closed: false };
	shownToasts.push(shown);
	return () => {
		shown.closed = true;
	};
});
export const openToasts = () => shownToasts.filter((toast) => !toast.closed);
/** A toast of this kind whose text holds `text`. */
export const toastWith = (kind: ModuleToast['kind'], text: string) =>
	expect.objectContaining({ kind, text: expect.stringContaining(text) });
/** What the library says in its window now, one line for each toast that is open. */
export const messages = () => {
	const box = document.createElement('div');
	for (const toast of openToasts()) {
		const line = document.createElement('p');
		line.dataset.kind = toast.kind;
		line.textContent = toast.text;
		box.append(line);
	}
	return box;
};

export async function scrollTo(scrollTop: number) {
	list().scrollTop = scrollTop;
	await fireEvent.scroll(list());
}

export const pause = (ms = 0) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/** The library says its songs changed: the pages in view are asked for again, and the pages out of view are dropped. */
export async function refreshList(view: ReturnType<typeof renderLibrary>, revision: number) {
	const page = vi.mocked(view.host.page);
	const asked = page.mock.calls.length;
	await view.rerender({ revision });
	await vi.waitFor(() => expect(page.mock.calls.length).toBeGreaterThan(asked));
	await pause();
}

/** Where the cursor is when it is over `line` of the list, as a drag reports it. */
export const atLine = (line: number, scrolled = 0): Position => ({
	x: LIST_LEFT + 20,
	y: LIST_TOP + line * ROW_HEIGHT - scrolled
});

/** The top of the line under a cursor `y` pixels below the top of the list, as it is scrolled now. */
export const lineUnder = (y: number) =>
	Math.round((y + list().scrollTop) / ROW_HEIGHT) * ROW_HEIGHT;

/** A library of 10 songs whose host moves the songs at once but answers late, while the rows on the page stay as they were. `move` gets the moves of the keys too. */
export function renderWithSlowMoves(options: RenderOptions = {}) {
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
	const moveByKeys = vi.fn<LibraryHost['moveByKeys']>((folderId, movedIds, line) =>
		move(folderId, movedIds, line)
	);
	const view = renderLibrary({ total: 10, first: [], move, moveByKeys, entryIds, ...options });
	const answerMove = async (turn: number, outcome: 'finish' | 'fail') => {
		await vi.waitFor(() => expect(answers.length).toBeGreaterThanOrEqual(turn));
		if (outcome === 'finish') answers[turn - 1].finish();
		else answers[turn - 1].fail({ kind: 'listChanged' });
		await pause();
	};
	return {
		...view,
		move,
		moveByKeys,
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

export const folderTree: FolderNode[] = [
	{ id: 'show', name: 'Show', children: [{ id: 'jingles', name: 'Jingles', children: [] }] },
	{ id: 'pop', name: 'Pop', children: [] }
];
export const treeRow = (name: string) => button(name).closest('li')!;
export const dialog = () => screen.getByRole('dialog');
export const inDialog = (name: string) => within(dialog()).getByRole('button', { name });
export const menuNames = (label: string) =>
	within(screen.getByRole('menu', { name: label }))
		.getAllByRole('menuitem')
		.map((entry) => entry.textContent!.trim());
export const showFolder = '/music/Show';
export const clash = (path: string, name: string) => ({
	path,
	name,
	newName: `${name} (1)`,
	canMerge: true
});
export const taken = (name: string, newName: string, canMerge = true) => ({
	kind: 'folderNameTaken',
	name,
	newName,
	canMerge
});

/** The pointer drag that interact.js was asked for by the rows that match `allowFrom`. */
export function dragBy(allowFrom: string, calls = interactable.draggable.mock.calls) {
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
export const onRow = (index: number): Position => ({
	x: LIST_LEFT + 20,
	y: LIST_TOP + index * ROW_HEIGHT + 10
});
export const overTree: Position = { x: 1, y: 1 };

export const orderTree: FolderNode[] = [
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
