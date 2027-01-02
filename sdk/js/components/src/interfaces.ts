// Source: crates/plugin-api/wit/interfaces. Update with `pnpm bindings`.
// This file is generated, so don't edit it.

/** What the interfaces of the app have, by the names that they have in a manifest. */
export interface AppInterfaces {
	'streamline:deck@1': { state: DeckState; commands: DeckCommands; events: DeckEvents };
	'streamline:now-playing-source@1': { state: NowPlayingSourceState; commands: object; events: object };
	'streamline:library@1': { state: LibraryState; commands: LibraryCommands; events: LibraryEvents };
	'streamline:master@1': { state: MasterState; commands: object; events: object };
	'streamline:microphone@1': { state: MicrophoneState; commands: MicrophoneCommands; events: object };
}

/**
 * Plays one song at a time. Every Deck window is an instance, with the id of the window. What its
 * commands, state and events mean is in `docs/plugins/interfaces.md`.
 *
 * Only a load is refused on a deck that plays. The other commands do what the buttons of the Deck
 * do, also on air. One that doesn't apply, such as `pause` on an empty deck, does nothing and is no
 * error. A value out of range is `failed`.
 */
export interface DeckCommands {
	/**
	 * Loads a song of the library by its id. It waits at its start, and plays once it is ready
	 * when `play` comes in the meantime. The song that is in the deck stays until then, and stays
	 * for good when the load fails.
	 *
	 * Gives the id of the load, which `loadId` and the events have too. It is higher than that of
	 * every load before it in this deck. A newer load takes the place of one that isn't ready.
	 *
	 * Fails with `playing` on a deck that plays, and with `unknownSong` when the library doesn't
	 * have the song. When the file can't be played, the event `loadFailed` says so.
	 *
	 * A module can have 16 loads on their way, and all modules together 64. Any more are `busy`. The
	 * loads of the user don't count. What the app didn't look up yet is dropped when the module stops.
	 */
	load(payload: { song: string }): number;
	/**
	 * Loads a song like `load`, but only in an empty deck where no other song is on its way.
	 * Gives nothing when the deck isn't empty.
	 */
	loadIfIdle(payload: { song: string }): number | null;
	/** Plays the song from where it is, and a song on its way once it is ready. */
	play(): null;
	/** Stops where the song is. */
	pause(): null;
	/** Stops and goes back to the start. The song stays in the deck. */
	stop(): null;
	/** Takes the song out of the deck at once, also one that plays or is on its way. */
	eject(): null;
	/**
	 * Goes to this many seconds into the song. At the end or past it, a song that plays ends, and a
	 * paused one ends at the next `play`.
	 */
	seek(payload: { seconds: number }): null;
	/** Sets the linear gain: 1 is 0 dB and 1.4125, the most there is, is +3 dB. */
	setVolume(payload: { volume: number }): null;
	/** Fades the song that plays to silence over 1 to 60,000 ms, and then takes it out. */
	fadeOut(payload: { durationMs: number }): null;
}

/** Every field is there from the start, except in a deck that couldn't start. */
export interface DeckState {
	/** Nothing when the deck is empty. */
	currentSong: DeckSong | null;
	/** The length of the song in seconds. Nothing when the deck is empty or the length isn't known. */
	duration: number | null;
	/** The deck has a song, and no load or seek is on its way. */
	isReady: boolean;
	/** Also during a fade-out. */
	isPlaying: boolean;
	/** The file is read too slowly, so the song waits. */
	isBuffering: boolean;
	/** The linear gain, from 0 to 1.4125. */
	volume: number;
	/** A queue fills this deck. The app has no queue yet, so it is always false. */
	acceptsFromQueue: boolean;
	/** When the deck last started to play, in milliseconds since 1970. */
	lastStartedAt: number | null;
	/** The load that brought the song that is in the deck. */
	loadId: number | null;
	/** The name of the file that is loading now. */
	loadingFile: string | null;
	/** The deck couldn't start, so it can't play. The other fields may be missing then. */
	startFailed: boolean;
	/** Live. Where the song is, in seconds. */
	position: number;
	/** Live. After the volume of the deck. */
	level: DeckLevel;
}

/** The payload of each event. */
export interface DeckEvents {
	/**
	 * A playing song has 10 seconds or less left. It comes once, and again when the song went back
	 * and gets there another time. It never comes for a song without a `duration`.
	 */
	nearEnd: DeckNearEnd;
	/** The song played to its end, or was faded out. The deck is empty by then. */
	ended: DeckEnded;
	/** A file couldn't be loaded. The song that was in the deck is still there. */
	loadFailed: DeckLoadFailed;
}

export interface DeckSong {
	/** Nothing for a file that isn't in the library. */
	id: string | null;
	title: string;
	artist: string | null;
	album: string | null;
}

/** Of the left and the right channel, linear. 1 is 0 dBFS. */
export interface DeckLevel {
	peak: [number, number];
	rms: [number, number];
}

export interface DeckNearEnd {
	loadId: number;
	/** In seconds. */
	remaining: number;
}

export interface DeckEnded {
	loadId: number;
}

export interface DeckLoadFailed {
	loadId: number;
	/**
	 * `missing`, `unreadable`, `empty`, `truncated`, `unsupported`, `unsupported_codec`,
	 * `no_audio`, `corrupt` or `busy`. More can come.
	 */
	reason: string;
	/** The name of the file. */
	file: string;
	/** `true` when a plugin asked for the load, and `false` when the user did. */
	byModule: boolean;
}

/**
 * Something with a title for the listeners. Every Deck window is one, with the id of the window. It
 * has no commands and no events.
 */
export interface NowPlayingSourceState {
	nowPlaying: NowPlayingSourceSong | null;
	/** Whether it can be heard now. A paused deck keeps its `nowPlaying`. */
	isPlaying: boolean;
	/** When it last started, in milliseconds since 1970. The one that started last is the newest. */
	lastStartedAt: number | null;
	/** Whether the title may go to the listeners. */
	sendMetadata: boolean;
}

export interface NowPlayingSourceSong {
	title: string;
	artist: string | null;
	album: string | null;
}

/**
 * The songs of the user, in lists. There is one library, and it always runs. The id of its instance
 * is `library`. Its state and events are in `docs/plugins/interfaces.md`.
 *
 * `readList` and `findSongs` change nothing, so `read` in the manifest is enough for them. Every
 * other command needs `control`, and is `denied` without it.
 *
 * A module can have 16 reads and 16 changes waiting. Any more are `busy`, and so is a change while
 * the database has no room. The changes of a module are done in the order in which it sends them.
 * The reads too, but they don't wait for its changes. Changes and adds that wait are dropped when
 * the module stops or the app quits. An add that has begun is finished.
 *
 * More songs, entries or paths than a command takes fail with `tooMany`, and then nothing is done.
 * More reasons can come.
 */
export interface LibraryCommands {
	/**
	 * Reads a page of a list, or searches it. Fails with `folderGone` when the list isn't there. A
	 * page with very long texts can be `tooLarge`: ask for it with a smaller `limit`.
	 */
	readList(payload: { query: LibraryListQuery }): LibraryPage;
	/**
	 * Looks up at most 200 songs. The answer has them in the same order, with nothing for one that
	 * isn't in the library.
	 */
	findSongs(payload: { songs: LibrarySongRef[] }): (LibrarySong | null)[];
	/**
	 * Adds files and folders. The app reads them after it answered, one add after another, and
	 * `imports` in the state shows how far it is. The adds of the user go first: one of a module that
	 * runs waits for them, and then goes on where it was. A module can have 8 adds there, and any
	 * more are `busy`. Fails with `folderGone` when the list isn't there.
	 */
	addFiles(payload: { request: LibraryAddRequest }): LibraryAddOutcome;
	/** Stops an add, also one that waits. What it added stays. */
	stopAdding(payload: { importId: number }): null;
	/**
	 * Takes at most 1,000 songs out of the library, so out of every list. Their files stay. One that
	 * isn't in the library is skipped.
	 */
	removeSongs(payload: { songs: string[] }): null;
	/**
	 * Deletes the files of at most 200 songs from the disk, and takes the songs out of the library.
	 * The files go to the trash of the system, or for good with `permanently`. The user isn't asked.
	 */
	deleteFiles(payload: { songs: string[]; permanently: boolean }): LibraryDeleteOutcome;
	/**
	 * Makes a folder at the bottom of another one, or of the top without `parentId`, and gives its
	 * id. The name loses the spaces around it, and is cut to 255 characters. Fails with `nameTaken`
	 * when a folder there has that name, ignoring capitals, with `nameEmpty`, with `folderGone` when
	 * the other folder isn't there, with `allMedia` for a folder in that list, with `tooDeep` for one
	 * at more than 32 levels, with `tooManyFolders` when the library has 10,000, and with
	 * `treeTooLarge` when the state `folders` would take more than 1 MiB.
	 */
	createFolder(payload: { name: string; parentId?: string | null }): string;
	/**
	 * Gives a folder another name, with the rules and the reasons of `createFolder`. A name that isn't
	 * longer never fails with `treeTooLarge`.
	 */
	renameFolder(payload: { folderId: string; name: string }): null;
	/**
	 * Moves a folder with everything in it, into another folder or to another place in its own. It
	 * keeps its id. Fails like `createFolder`, and with `intoItself` when the other folder is the
	 * folder itself or one in it.
	 */
	moveFolder(payload: { request: LibraryMoveFolderRequest }): null;
	/**
	 * Deletes a folder with the folders in it. The songs stay in the library. The user isn't asked,
	 * and there is no undo. Fails with `folderGone`, and with `allMedia` for that list.
	 */
	deleteFolder(payload: { folderId: string }): null;
	/**
	 * Puts songs in a folder, in the order given. Gives the ids of their entries in the same order,
	 * with nothing for a song that isn't in the library. Fails with `folderGone`, and with `allMedia`
	 * for that list.
	 */
	addEntries(payload: { request: LibraryAddEntriesRequest }): (number | null)[];
	/**
	 * Moves entries to another list, or to another place in their own. Out of `all-media` it adds
	 * their songs to the folder, and they stay there too. Gives the ids that the entries have now, in
	 * the order of the request, with nothing for one that wasn't in the list. Fails with `folderGone`
	 * when one of the lists isn't there, and with `allMedia` for a move from a folder to that list.
	 */
	moveEntries(payload: { request: LibraryMoveEntriesRequest }): (number | null)[];
	/**
	 * Takes at most 1,000 entries out of a folder, by their ids. Their songs stay in the library. Out
	 * of `all-media` it does what `removeSongs` does. An entry that isn't in the list is skipped.
	 */
	removeEntries(payload: { folderId: string; entries: number[] }): null;
}

export interface LibraryState {
	/** The folders at the top, in the order of the user. */
	folders: LibraryFolder[];
	/** Goes up with every change of a folder or a list. */
	revision: number;
	/**
	 * The adds that run or wait, in the order in which they are done. Those of the user are here
	 * too. One that is done is no longer here.
	 */
	imports: LibraryImport[];
}

/** The payload of each event. */
export interface LibraryEvents {
	/**
	 * Songs came into these lists, left them or got another place, or a song in them changed, such
	 * as one whose file is missing now. It comes after its `revision` is in the state.
	 */
	listsChanged: LibraryListsChanged;
}

export interface LibrarySong {
	/**
	 * The id that `load` of a deck takes. A song gets another one when its file changes, and is
	 * then still found by its `path`. When the file moves, both are new.
	 */
	id: string;
	/**
	 * The name of the file when the song has no title. This and the next two are cut to 1,000
	 * characters.
	 */
	title: string;
	artist: string | null;
	album: string | null;
	/** In seconds. Nothing when it isn't known. */
	duration: number | null;
	/** Where the file is on the disk. */
	path: string;
	/** The app couldn't open the file the last time that it looked. */
	missing: boolean;
}

/** A song in a list. A folder can have the same song twice, so the place has an id too. */
export interface LibraryEntry {
	/**
	 * It stays the same when the entry gets another place in its list, and when the file of the
	 * song changes. In another list the entry gets a new one. No other entry ever gets it.
	 */
	id: number;
	song: LibrarySong;
}

export interface LibraryListQuery {
	/**
	 * A folder, by its id in the field `folders` of the state, or `all-media` for the whole
	 * library.
	 */
	folderId: string;
	/**
	 * Only songs with all of these words in their title, artist, album or path. Case doesn't
	 * count for the letters a to z. At most 20 words of 100 characters count.
	 */
	text?: string | null;
	/** How many entries to skip, from the top of the list. */
	offset: number;
	/** 200 when it is left out, which is also the most. */
	limit?: number | null;
}

export interface LibraryPage {
	/** In the order of the list. */
	entries: LibraryEntry[];
	/** How many entries there are on all pages together. */
	total: number;
}

/** How to say which song it is. */
export type LibrarySongRef =
	| { id: string }
	/** The whole path, written as it is in `song`. */
	| { path: string };

export interface LibraryAddRequest {
	/**
	 * Files, and folders of which every song is added, also those in their subfolders. At most
	 * 200.
	 */
	paths: string[];
	/**
	 * The list that the songs go to the bottom of, as in `LibraryListQuery`. Songs in a folder are in
	 * `all-media` too.
	 */
	folderId: string;
}

export interface LibraryRefusedPath {
	path: string;
	/**
	 * `relative` for one that isn't whole or has `..` in it, `networkPath` for a Windows network
	 * share without a drive letter, `notFound` or `unreadable`. More can come.
	 */
	reason: string;
}

export interface LibraryAddOutcome {
	/** The add in the field `imports` of the state. Nothing when no path could be added. */
	importId: number | null;
	/** The paths that are left out. */
	refused: LibraryRefusedPath[];
}

export interface LibraryFailedDelete {
	song: string;
	/**
	 * `inDeck` for a song that is in a deck or loads into one, `gone` when there is no file any
	 * more, `inUse` when another program has it open, `noTrash` on a drive without a trash,
	 * `unknownSong` or `failed`. More can come.
	 */
	reason: string;
}

export interface LibraryDeleteOutcome {
	/** The songs whose files are deleted. They are no longer in the library. */
	deleted: string[];
	/** The songs that keep their file, and their place in the library. */
	failed: LibraryFailedDelete[];
	/**
	 * The songs in `deleted` are still in the library, because the app couldn't save that they
	 * are gone. `removeSongs` takes them out.
	 */
	removalFailed: boolean;
}

export interface LibraryMoveFolderRequest {
	folderId: string;
	/** The folder that it goes into. Nothing for the top. */
	parentId?: string | null;
	/**
	 * The folder there that it goes above. It goes to the bottom without one, and also when that
	 * one isn't there any more.
	 */
	beforeId?: string | null;
}

export interface LibraryAddEntriesRequest {
	/** A folder. `all-media` has every song already. */
	folderId: string;
	/** The ids of at most 1,000 songs. A folder can have the same song twice. */
	songs: string[];
	/**
	 * The entry of the folder that they go above. They go to the bottom without one, and also when
	 * that one isn't there any more.
	 */
	beforeId?: number | null;
}

export interface LibraryMoveEntriesRequest {
	/** The list that they are in. */
	fromFolderId: string;
	/** The ids of at most 1,000 entries. They keep the order of their list, whatever the order here. */
	entries: number[];
	/** The list that they go to, which can be the same one. */
	toFolderId: string;
	/** The entry of that list that they go above, as in `LibraryAddEntriesRequest`. */
	beforeId?: number | null;
}

/** A folder of the user. */
export interface LibraryFolder {
	/** What `folderId` is in a command. */
	id: string;
	name: string;
	/** The folders in it, in the order of the user. */
	children: LibraryFolder[];
}

/** Songs that are being added. */
export interface LibraryImport {
	/** The `importId` that `addFiles` gives. */
	id: number;
	/**
	 * `waiting`, `adding`, `diskMissing` or `failed`. The app tries the last two again at its next
	 * start. More can come.
	 */
	state: string;
	/** Nothing until the files are counted. */
	total: number | null;
	done: number;
	/** How many files were in the list before. */
	alreadyThere: number;
	/** The folders that couldn't be read. */
	unreadable: string[];
}

export interface LibraryListsChanged {
	revision: number;
	/** Nothing when more than 200 lists changed. It can be any of them then. */
	folderIds: string[] | null;
}

/**
 * The mix that an encoder gets, unless the user picks another input for it. What this computer plays
 * is another mix, the monitor. It has one instance, `master`, which is always there, and no commands
 * and no events.
 */
export interface MasterState {
	/** Live. */
	level: MasterLevel;
}

/** Of the left and the right channel, linear. 1 is 0 dBFS. */
export interface MasterLevel {
	peak: [number, number];
	rms: [number, number];
}

/**
 * Puts what someone says on air. Every Microphone window is an instance, with the id of the window.
 * What its commands and its state mean is in `docs/plugins/interfaces.md`.
 *
 * The device records for as long as the window is there, also off air. So the first syllable after
 * `pttDown` is on air too.
 */
export interface MicrophoneCommands {
	/**
	 * Puts the microphone on air until `pttUp`, like the talk button while it is held. A lock ends
	 * with this: the next `pttUp` takes the microphone off air.
	 *
	 * Fails with `noDevice` when no device records: it is gone, or the system keeps the microphone from
	 * the app.
	 */
	pttDown(): null;
	/** Takes the microphone off air, unless it is locked. */
	pttUp(): null;
	/**
	 * With `true` the microphone stays on air without anyone who holds a button. With `false` a lock
	 * ends, and the microphone goes off air. Fails like `pttDown`.
	 */
	lock(payload: { locked: boolean }): null;
}

/** Every field is there from the start. */
export interface MicrophoneState {
	/**
	 * The microphone is on air: its button is held, or it is locked. It goes off air by itself when
	 * its device is gone for a second, and never comes back on air by itself.
	 */
	isLive: boolean;
	/** It stays on air without anyone who holds a button. */
	isLocked: boolean;
	/**
	 * `opening`, `open`, `missing`, or `denied` when the system keeps the microphone from the app.
	 * More can come. It only records while this is `open`.
	 */
	status: string;
	/** The device that is open, or the one that is missing. */
	inputDevice: MicrophoneInputDevice;
	channel: MicrophoneChannelPick;
	/** How many channels the device has. Nothing while none is open. */
	channelCount: number | null;
	/** The buffer of the device. Nothing while none is open, or when the device doesn't tell. */
	bufferFrames: number | null;
	/** Live. After the gain of the microphone, whether it is on air or not. */
	level: MicrophoneLevel;
}

export interface MicrophoneInputDevice {
	/** Nothing when the microphone uses the default device and there is none. */
	id: string | null;
	/** Nothing until the app has seen the device once. */
	name: string | null;
}

/**
 * The channels of the device that are heard on the left and on the right. They count from 0. One
 * channel on both sides has the same number twice.
 */
export interface MicrophoneChannelPick {
	left: number;
	right: number;
}

/** Of the left and the right channel, linear. 1 is 0 dBFS. */
export interface MicrophoneLevel {
	peak: [number, number];
	rms: [number, number];
}

/** The fields that Streamline sends in `live` messages, by the name of the interface. */
export const LIVE_FIELDS: Record<string, readonly string[]> = {
	'streamline:deck@1': ['position', 'level'],
	'streamline:master@1': ['level'],
	'streamline:microphone@1': ['level']
};
