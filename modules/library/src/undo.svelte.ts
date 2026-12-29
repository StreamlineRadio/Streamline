import type { KeyMoves } from './key-moves';
import type { FolderChange, SongChange } from './library-state';
import { m } from './paraglide/messages.js';
import type { Selection } from './selection.svelte';
import type { LibraryHost } from './types';
import {
	changeErrorToast,
	folderErrorToast,
	information,
	undoneToasts,
	undoSongsErrorToast,
	type Said
} from './words';

/** What "Undo" does to the last change to the songs of a list. */
const SONG_TITLES: Record<SongChange, () => string> = {
	order: () => m.library_undo_songs_move_title(),
	move: () => m.library_undo_songs_move_title(),
	add: () => m.library_undo_songs_add_title(),
	remove: () => m.library_undo_songs_remove_title(),
	import: () => m.library_undo_import_title()
};

/** What "Undo" uses of the Library. */
interface UndoContext {
	readonly host: LibraryHost;
	readonly shownFolderId: string;
	readonly undoSortFolderId: string | null;
	readonly undoFolders: FolderChange | null;
	readonly undoSongs: SongChange | null;
	selection: Selection;
	numbers: Intl.NumberFormat;
	keyMoves: Pick<KeyMoves, 'finishRunningPress' | 'isPressRunning'>;
	say(toasts: Said[]): void;
}

/** One button and Ctrl+Z, which undo the last change of songs or folders, or else the last sort of the list that shows. */
export function createUndo(library: UndoContext) {
	const { selection, numbers, keyMoves, say } = library;

	const canUndoSort = $derived(
		library.undoSortFolderId !== null && library.undoSortFolderId === library.shownFolderId
	);
	const canUndo = $derived(
		canUndoSort || library.undoFolders !== null || library.undoSongs !== null
	);
	const title = $derived.by(() => {
		if (library.undoSongs !== null) return SONG_TITLES[library.undoSongs]();
		if (library.undoFolders === 'move') return m.library_undo_folder_move_title();
		return library.undoFolders === 'sort' ? m.library_undo_folders_title() : m.library_undo_title();
	});

	let isUndoing = false;

	/** The undo of a large add takes a moment. There is one Undo, so another press in that time has nothing to undo. */
	async function undoLast() {
		if (isUndoing) return;
		isUndoing = true;
		try {
			await undoLastChange();
		} finally {
			isUndoing = false;
		}
	}

	/** A press of Alt+Up or Down that still moves songs ends first, as that is the last change. Its answer may come before the state that says so. */
	async function undoLastChange() {
		const hasMovedSongs = await keyMoves.finishRunningPress();
		if (hasMovedSongs || library.undoSongs !== null) await undoSongs();
		else if (library.undoFolders !== null) await undoFolders(library.undoFolders);
		else if (canUndoSort) await undoSort();
	}

	async function undoSongs() {
		try {
			const undone = await library.host.undoSongs();
			if (undone.leftFolderIds.includes(library.shownFolderId)) selection.clear();
			say(undoneToasts(undone));
		} catch (err) {
			say([undoSongsErrorToast(err)]);
		}
	}

	async function undoFolders(change: FolderChange) {
		const fallback =
			change === 'move' ? m.library_undo_folder_move_failed() : m.library_undo_failed();
		try {
			const missing = await library.host.undoFolders();
			if (!missing) return;
			const { folderName: name, count } = missing;
			say([
				information(m.library_folder_back_without({ name, count, total: numbers.format(count) }))
			]);
		} catch (err) {
			say([folderErrorToast(err, fallback)]);
		}
	}

	async function undoSort() {
		await library.host.undoSort(library.shownFolderId).catch((err) => {
			say([changeErrorToast(err, m.library_undo_failed())]);
		});
	}

	return {
		get canUndo() {
			return canUndo;
		},
		get title() {
			return title;
		},
		/** For Ctrl+Z: also while a press of Alt+Up or Down moves songs, before the button shows for it. */
		canUndoWithKeys: () => canUndo || keyMoves.isPressRunning(),
		undoLast
	};
}
