import type { FolderNode } from './folder-tree';
import type { FileCheck, ImportProgress, ImportState } from './types';

/** The store interface the host publishes the library in. */
export const LIBRARY_INTERFACE = 'streamline:library@1';
/** The store instance of the one library. */
export const LIBRARY_INSTANCE = 'library';

/** A sort of the folders of a level, or the move of one folder. */
export type FolderChange = 'sort' | 'move';

/** Songs that got another place in their list, went to another list, or were added to or removed from a folder. */
export type SongChange = 'order' | 'move' | 'add' | 'remove';

export type LibraryState = {
	/** Changes whenever a list may hold other items than before. */
	revision: number;
	imports: ImportProgress[];
	/** The list whose last sort can be undone, if there is one. */
	undoSortFolderId: string | null;
	/** The last change of the folders that can be undone. */
	undoFolders: FolderChange | null;
	/** The last change to the songs of a list that can be undone. At most one of these three is set. */
	undoSongs: SongChange | null;
	/** How far the check of all files is, or `null` while none runs. */
	fileCheck: FileCheck | null;
	/** The folder tree without All media. `undefined` until the host has published the library. */
	folders: FolderNode[] | undefined;
};

type Fields = Record<string, unknown>;

const STATES: readonly unknown[] = [
	'waiting',
	'adding',
	'diskMissing',
	'failed'
] satisfies ImportState[];

const SONG_CHANGES: readonly unknown[] = ['order', 'move', 'add', 'remove'] satisfies SongChange[];

const count = (value: unknown) => (typeof value === 'number' ? value : 0);

const isRecord = (value: unknown): value is Fields => typeof value === 'object' && value !== null;

function readImport(value: unknown): ImportProgress | undefined {
	if (!isRecord(value) || typeof value.id !== 'number' || !STATES.includes(value.state)) {
		return undefined;
	}
	return {
		id: value.id,
		state: value.state as ImportState,
		total: typeof value.total === 'number' ? value.total : null,
		done: count(value.done),
		alreadyThere: count(value.alreadyThere),
		unreadable: Array.isArray(value.unreadable)
			? value.unreadable.filter((folder) => typeof folder === 'string')
			: []
	};
}

function readFolders(value: unknown): FolderNode[] {
	if (!Array.isArray(value)) return [];
	return value.flatMap((folder) =>
		isRecord(folder) && typeof folder.id === 'string' && typeof folder.name === 'string'
			? [{ id: folder.id, name: folder.name, children: readFolders(folder.children) }]
			: []
	);
}

export function readLibrary(state: Fields | undefined): LibraryState {
	const imports = Array.isArray(state?.imports) ? state.imports : [];
	return {
		revision: count(state?.revision),
		undoSortFolderId: typeof state?.undoSortFolderId === 'string' ? state.undoSortFolderId : null,
		undoFolders:
			state?.undoFolders === 'sort' || state?.undoFolders === 'move' ? state.undoFolders : null,
		undoSongs: SONG_CHANGES.includes(state?.undoSongs) ? (state?.undoSongs as SongChange) : null,
		fileCheck:
			typeof state?.fileCheckDone === 'number' && typeof state.fileCheckTotal === 'number'
				? { done: state.fileCheckDone, total: state.fileCheckTotal }
				: null,
		folders: state ? readFolders(state.folders) : undefined,
		imports: imports.map(readImport).filter((progress) => progress !== undefined)
	};
}
