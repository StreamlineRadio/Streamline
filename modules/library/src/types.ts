// The shapes of the host's library commands. The app implements `LibraryHost` with its generated
// bindings, so a change on the Rust side fails its type check.

export interface Song {
	id: string;
	title: string;
	artist: string | null;
	album: string | null;
	durationSec: number | null;
	path: string;
}

export interface SongPage {
	songs: Song[];
	/** How many songs match, also when `songs` holds fewer. */
	total: number;
}

/** A scan that is running. */
export interface Scan {
	/** `null` while the files are still being counted. */
	total: number | null;
	scanned: number;
}

export interface Folder {
	path: string;
	/** `null` while the folder isn't being scanned. */
	scan: Scan | null;
}

/** What the module needs from the host. The promises reject with the command's error. */
export interface LibraryHost {
	/** Opens the folder picker. Empty when the user cancels. */
	pickFolders(): Promise<string[]>;
	/** Adds a folder and starts to scan it. */
	addFolder(path: string): Promise<unknown>;
	/** Never touches the files in it. */
	removeFolder(path: string): Promise<unknown>;
	scanFolder(path: string): Promise<unknown>;
	/** The first songs that match. Blank text matches every song. */
	search(text: string): Promise<SongPage>;
	/** Loads the song into the deck. */
	loadSong(songId: string): Promise<unknown>;
}
