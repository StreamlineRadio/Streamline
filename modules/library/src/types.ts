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
}

export interface ItemPage {
	items: LibraryItem[];
	/** How many items match, over all pages. */
	total: number;
}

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

/** Where files from the file manager are, in CSS pixels of the window. */
/** A path that an add left out. `reason` is why, as the host says it. */
export interface SkippedPath {
	path: string;
	reason: string;
}

/** What the window says after something the user did. It closes by itself. */
export interface Notice {
	id: number;
	text: string;
	isError: boolean;
}

export interface Position {
	x: number;
	y: number;
}

export interface Dropped extends Position {
	paths: string[];
}

/** What the module needs from the host. The promises reject with the command's error. */
export interface LibraryHost {
	/** Opens the file picker for songs. Empty when the user cancels. */
	pickFiles(): Promise<string[]>;
	/** Opens the folder picker. Empty when the user cancels. */
	pickFolders(): Promise<string[]>;
	/** The page of All media that starts at `offset`. Blank text matches every item. */
	page(text: string, offset: number): Promise<ItemPage>;
	/**
	 * Adds the songs of the paths at the line above the entry, or at the bottom without one. Answers
	 * with the paths it left out because they can't be added, each with why: the rest went in.
	 */
	add(paths: string[], beforeEntryId: number | null): Promise<SkippedPath[]>;
	/** Ends the add. What it already added stays. */
	stopImport(importId: number): Promise<unknown>;
	/** Loads the song into the deck. */
	loadSong(songId: string): Promise<unknown>;
	/**
	 * Calls `listener` with the adds that run or wait as they are now, and again at every change
	 * of them, also when the next change comes right after. Returns the function that stops
	 * listening.
	 */
	onImports(listener: (imports: ImportProgress[]) => void): () => void;
	/** Calls `listener` with the files the user drops on the window. */
	onDrop(listener: (dropped: Dropped) => void): () => void;
}
