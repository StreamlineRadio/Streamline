// The shapes of the host's library commands. The app implements `LibraryHost` with its generated
// bindings, so a change on the Rust side fails its type check.

export interface LibraryItem {
	/** The place of the item in the list. Never used again once the item leaves the list. */
	entryId: number;
	songId: string;
	title: string;
	artist?: string | null;
	album?: string | null;
	durationSec?: number | null;
	path: string;
	/** The last check of the file could not open it. */
	missing: boolean;
	/**
	 * The file is damaged, or of a kind that the app doesn't read, so a deck can't play the song, or
	 * not to its end. False when it is missing.
	 */
	unplayable: boolean;
	/** A song that is `unplayable` and still plays in part: a deck stops before its end. */
	stopsEarly: boolean;
}

export interface ItemPage {
	items: LibraryItem[];
	/** How many items match, over all pages. */
	total: number;
}

/** The id of the fixed list with every item. */
export const ALL_MEDIA = 'all-media';

/** More entries than a list holds: the host answers with the ones there are. */
export const EVERY_ENTRY = 2 ** 32 - 1;

/** The key of the window setting that gives the rows one line each. */
export const COMPACT_VIEW = 'compactView';

/** What "Sort all" sorts by. */
export type SortField =
	'title' | 'artist' | 'album' | 'length' | 'fileName' | 'dateAddedToList' | 'dateAddedToLibrary';

export type SortDirection = 'ascending' | 'descending';

/** What "Copy" puts on the clipboard of each song. */
export type CopyWhat = 'title' | 'artist' | 'artistAndTitle' | 'fileLocation';

export type ImportState = 'waiting' | 'adding' | 'diskMissing' | 'failed';

/** An add that runs or waits. */
export interface ImportProgress {
	id: number;
	state: ImportState;
	/** `null` until the files are counted. */
	total: number | null;
	done: number;
	/** How many of the files were in the list already. */
	alreadyThere: number;
	/** The folders under what was added that can't be read. Their files are not added. */
	unreadable: string[];
}

/** A path that an add left out. `reason` is why, as the host says it. */
export interface SkippedPath {
	path: string;
	reason: string;
}

export interface Position {
	x: number;
	y: number;
}

export interface Dropped extends Position {
	paths: string[];
}

/** Where files from the file manager are dragged over the app. */
export interface DragOver extends Position {
	/** Whether there are files and folders among them. Not there until the host knows. */
	dragged?: { files: boolean; folders: boolean } | null;
}

/** A folder that is added whose name a folder in the list has already, or an earlier added folder gets. */
export interface FolderClash {
	path: string;
	/** The name of the folder that is there. */
	name: string;
	/** The first free numbered name, such as `Pop (1)`. */
	newName: string;
	/** False when the folder there is All media, which is never merged into. */
	canMerge: boolean;
}

/** What an add would run into, so the window can ask before it starts. */
export interface AddCheck {
	/** The added paths that are folders. */
	folders: string[];
	/** The added paths that are not, but not those inside a folder that is added too. */
	files: string[];
	/** The paths that can't be added, with why. */
	skipped: SkippedPath[];
	/** One of those folders holds a folder. */
	hasSubfolders: boolean;
	/** The folders that clash, for when they become folders in the list. */
	clashes: FolderClash[];
}

/** The answer to the question about a folder whose name is taken. */
export type FolderChoice = { kind: 'merge' } | { kind: 'name'; name: string };

/** The songs that a folder came back without. */
export interface MissingSongs {
	folderName: string;
	count: number;
}

/** What the undo of a change to the songs of a list did. */
export interface UndoneSongs {
	/** How many songs can't go back, as they are not in the library any more. */
	missing: number;
	/** The list that songs were taken out of: the one they had moved to, or were added to. */
	leftFolderId: string | null;
}

/** A line between the folders of a level that a folder is dropped at. */
export interface DropLine {
	/** The folder below the line, or `null` for the line below the last one. */
	beforeFolderId: string | null;
}

export interface AddRequest {
	paths: string[];
	/** The list the songs land in. */
	folderId: string;
	/** The entry below the line the songs land above, or the bottom for `null`. */
	beforeEntryId: number | null;
	/** "Keep the subfolders as folders". */
	keepSubfolders: boolean;
	/**
	 * Each folder becomes a folder in the list, also without `keepSubfolders`: it then holds the
	 * songs of its subfolders too.
	 */
	asFolders: boolean;
	/**
	 * With `asFolders`: the line of the list the folders land at, also one that merges. For `null` new
	 * ones go to the bottom, and one that merges changes no places.
	 */
	folderLine: DropLine | null;
	choices: { path: string; choice: FolderChoice }[];
}

/** What a rename or move of a folder does when a folder there has the name already. */
export type OnNameClash = 'refuse' | 'merge' | 'number';

/** Which songs "Delete from device" deletes the files of. */
export type DeleteItems =
	| { kind: 'entries'; folderId: string; entryIds: number[] }
	/** Songs an earlier delete named, such as those whose drive has no trash. */
	| { kind: 'songs'; songIds: string[] };

export type DeleteProblem = 'inDeck' | 'gone' | 'inUse' | 'noTrash' | 'failed';

/** What "Delete from device" did. */
export interface DeleteOutcome {
	/** How many files are deleted. Their songs left the library, unless `removalFailed`. */
	deleted: number;
	/** The songs whose file stays, each with why. They are still in the library. */
	failed: { songId: string; title: string; reason: DeleteProblem }[];
	/** The files are deleted, but their songs are still in the library. */
	removalFailed: boolean;
}

/** Songs of the Library on their way to another window of the app, such as a Deck. */
export interface OutgoingSongs {
	/** Tells the host where the pointer is. A window that takes the songs shows it. */
	move(at: DragPoint): void;
	/** Gives the songs to the window at that point. One that takes no songs gets none. */
	drop(at: DragPoint): Promise<unknown>;
	cancel(): void;
}

/** Where the pointer is, and whether Shift is held, and Ctrl, or Option on a Mac, for a copy. */
export interface DragPoint extends Position {
	shift: boolean;
	copy: boolean;
}

/** How far a check of all files is: the songs it has been through, of those in the library. */
export type FileCheck = { done: number; total: number };

/** What the module needs from the host. The promises reject with the command's error. */
export interface LibraryHost {
	/** Opens the file picker for songs. Empty when the user cancels. */
	pickFiles(): Promise<string[]>;
	/** Opens the folder picker. Empty when the user cancels. */
	pickFolders(): Promise<string[]>;
	/**
	 * The page of the list that starts at `offset`. Blank text matches every item. With
	 * `onlyMarked`, only the items with a mark: a missing file, or one that a deck can't play, or
	 * not to its end.
	 */
	page(folderId: string, text: string, offset: number, onlyMarked: boolean): Promise<ItemPage>;
	/** Which of the paths are folders, and which of those clash with a folder in the list. */
	checkAdd(folderId: string, paths: string[]): Promise<AddCheck>;
	/**
	 * Adds the songs of the paths. Answers with the paths it left out because they can't be added,
	 * each with why: the rest went in.
	 */
	add(request: AddRequest): Promise<SkippedPath[]>;
	/** Ends the add. What it already added stays. */
	stopImport(importId: number): Promise<unknown>;
	/**
	 * The ids of the entries at the positions `offset` to `offset + count` of the items that `page`
	 * lists for the text and `onlyMarked`, in the order of the list. It is how a range, or all of a
	 * list, gets selected.
	 */
	entryIds(
		folderId: string,
		text: string,
		offset: number,
		count: number,
		onlyMarked: boolean
	): Promise<number[]>;
	/**
	 * Moves the entries to the line of their list, in order, where 0 is above the first item and the
	 * number of items is below the last, as the list is drawn now.
	 */
	move(folderId: string, entryIds: number[], line: number): Promise<unknown>;
	/**
	 * Moves the entries as `move` does, for a press of the keys that move songs. The moves of one
	 * `keyRow` that come right after each other are one change for `undoSongs`.
	 */
	moveByKeys(folderId: string, entryIds: number[], line: number, keyRow: string): Promise<unknown>;
	/**
	 * Moves the entries to the line of another list, or to its bottom for `null`. Out of All media
	 * the songs are added, since they stay in it.
	 */
	moveTo(
		fromFolderId: string,
		entryIds: number[],
		toFolderId: string,
		line: number | null
	): Promise<unknown>;
	/** Adds the songs of the entries to the line of a list, or to its bottom for `null`. */
	addTo(
		fromFolderId: string,
		entryIds: number[],
		toFolderId: string,
		line: number | null
	): Promise<unknown>;
	/** Sorts the whole list at once. The host keeps the old order for `undoSort`. */
	sort(folderId: string, field: SortField, direction: SortDirection): Promise<unknown>;
	/** Puts the whole list in a random order at once. The host keeps the old order for `undoSort`. */
	shuffle(folderId: string): Promise<unknown>;
	/**
	 * Puts one line of text of each song of the entries on the clipboard, in the order of the list.
	 * A song without an artist has no line for `artist`.
	 */
	copy(folderId: string, entryIds: number[], what: CopyWhat): Promise<unknown>;
	/** Puts the list back in the order it had before the last sort or shuffle. */
	undoSort(folderId: string): Promise<unknown>;
	/**
	 * Undoes the last `move`, `moveTo`, `addTo` or `remove` from a folder: the songs go back to their
	 * places, or leave the folder they were added to. Rejects when the folder they were in is gone.
	 */
	undoSongs(): Promise<UndoneSongs>;
	/** Takes the entries out of the list. In All media that takes the songs out of the library. */
	remove(folderId: string, entryIds: number[]): Promise<unknown>;
	/** Takes the songs of the entries out of the library. Their files stay on disk. */
	removeFromLibrary(folderId: string, entryIds: number[]): Promise<unknown>;
	/** Creates a folder at the top level for `null`, and answers with its id. */
	createFolder(parentId: string | null, name: string): Promise<string>;
	/** Answers with the id of the folder that holds its songs now: its own, or the one it merged into. */
	renameFolder(folderId: string, name: string, onClash: OnNameClash): Promise<string>;
	/**
	 * Moves the folder into `parentId`, or to the top level for `null`: to the line there, or to the
	 * bottom without one. A folder that it merges into goes to the line too. Answers as `renameFolder`
	 * does. The host keeps where it was, and what merged, for `undoFolders`.
	 */
	moveFolder(
		folderId: string,
		parentId: string | null,
		line: DropLine | null,
		onClash: OnNameClash
	): Promise<string>;
	/**
	 * Sorts the folders directly in the folder by name, or those at the top level for `null`. The host
	 * keeps the old order for `undoFolders`.
	 */
	sortFolders(parentId: string | null): Promise<unknown>;
	/**
	 * Undoes the last sort of folders or the last move of one: the folders get their old order, or the
	 * folder goes back where it was, and splits off again when it merged. Answers with the songs that
	 * it came back without, as they left the merged folder since. Rejects, and changes nothing, when a
	 * folder is in the way.
	 */
	undoFolders(): Promise<MissingSongs | null>;
	/** Deletes the folder with its subfolders. Their songs stay in the library. */
	deleteFolder(folderId: string): Promise<unknown>;
	/**
	 * Loads the song into the deck the host picks. The host checks its file too. Resolves once the
	 * deck is done with the load, and rejects when the deck goes away first.
	 */
	loadSong(songId: string): Promise<unknown>;
	/** The user drags the songs of these entries, which can also go to the other windows of the app. */
	dragSongs(folderId: string, entryIds: number[]): OutgoingSongs;
	/**
	 * Checks the files of the songs in the background. A song whose file can't be opened turns
	 * missing, and one whose file is back turns normal, each with the songs of its folder on disk.
	 * The list changes its revision when a check found something.
	 */
	checkFiles(songIds: string[]): Promise<unknown>;
	/**
	 * Checks the files of all songs in the background, also of those that were never in view. How far
	 * that is comes in as a `FileCheck`. Does nothing while such a check runs.
	 */
	checkAllFiles(): Promise<unknown>;
	/** Opens the file picker for one song. Empty when the user cancels. */
	pickFile(): Promise<string[]>;
	/**
	 * "Locate file": gives the song of the entry the picked file, and fixes the other missing songs
	 * that moved along with it. Answers with how many songs have a new file.
	 */
	locate(folderId: string, entryId: number, path: string): Promise<number>;
	/** Deletes the files of the songs, to the trash or for good. The songs whose file goes leave the library. */
	deleteFromDevice(items: DeleteItems, permanently: boolean): Promise<DeleteOutcome>;
	/** Keeps the folder the window has open, so it opens there the next time. */
	saveOpenFolder(folderId: string): void;
	/** "Don't ask again": "Remove from this folder" stops asking first, in every Library window. */
	stopAskingBeforeRemoving(): Promise<unknown>;
	/**
	 * Calls `listener` with the adds that run or wait as they are now, and again at every change
	 * of them, also when the next change comes right after. Returns the function that stops
	 * listening.
	 */
	onImports(listener: (imports: ImportProgress[]) => void): () => void;
	/** Calls `listener` with the files the user drops on the window. */
	onDrop(listener: (dropped: Dropped) => void): () => void;
}
