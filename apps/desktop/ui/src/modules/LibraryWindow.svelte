<script module lang="ts">
	/** The module id of a Library window in a layout. */
	export const LIBRARY_MODULE_ID = 'streamline.library';
</script>

<script lang="ts">
	import type { ShowToast } from '@streamline/components';
	import {
		ALL_MEDIA,
		COMPACT_VIEW,
		LIBRARY_INSTANCE,
		LIBRARY_INTERFACE,
		Library,
		readLibrary,
		type LibraryHost
	} from '@streamline/module-library';
	import { untrack } from 'svelte';
	import { commands, type ModuleInstance } from '../lib/bindings';
	import { FILE_DROP_INTERFACE, readDropped, readOver } from '../lib/file-drop';
	import { SongDrag } from '../lib/song-drag';
	import type { HostStore } from '../lib/store.svelte';
	import { m } from '../paraglide/messages.js';
	import { parseSettings, type WindowSaves } from '../windows/window-settings';

	/** The extensions the decoders play, as the host adds them. */
	const SONG_EXTENSIONS = ['mp3', 'aac', 'm4a', 'flac', 'ogg', 'opus', 'wav'];
	const ASK_BEFORE_REMOVING = 'library.askBeforeRemovingFromFolder';

	let {
		store,
		moduleWindow,
		saves,
		showToast,
		inFocus = true
	}: {
		store: HostStore;
		moduleWindow: ModuleInstance;
		saves: WindowSaves;
		showToast: ShowToast;
		inFocus?: boolean;
	} = $props();

	const songFiles = [{ name: m.library_song_files(), extensions: SONG_EXTENSIONS }];

	/** A song loads into the deck the host picks, so the Library names none. */
	const host: LibraryHost = {
		pickFiles: () => commands.pickFiles(songFiles, true),
		pickFile: () => commands.pickFiles(songFiles, false),
		pickFolders: () => commands.pickFolders(true),
		page: (folderId, text, offset, onlyMarked) =>
			commands.libraryPage(folderId, text, offset, onlyMarked),
		checkAdd: (folderId, paths) => commands.libraryCheckAdd(folderId, paths),
		add: async (request) => (await commands.libraryAdd(request)).skipped,
		stopImport: (importId) => commands.libraryStopImport(importId),
		entryIds: (folderId, text, offset, count, onlyMarked) =>
			commands.libraryEntryIds(folderId, text, offset, count, onlyMarked),
		move: (folderId, entryIds, line) => commands.libraryMove(folderId, entryIds, folderId, line),
		moveByKeys: (folderId, entryIds, line, keyRow) =>
			commands.libraryMoveByKeys(folderId, entryIds, line, keyRow),
		moveTo: (fromFolderId, entryIds, toFolderId, line) =>
			commands.libraryMove(fromFolderId, entryIds, toFolderId, line),
		addTo: (fromFolderId, entryIds, toFolderId, line) =>
			commands.libraryAddTo(fromFolderId, entryIds, toFolderId, line),
		sort: (folderId, field, direction) => commands.librarySort(folderId, field, direction),
		shuffle: (folderId) => commands.libraryShuffle(folderId),
		copy: (folderId, entryIds, what) => commands.libraryCopy(folderId, entryIds, what),
		undoSort: (folderId) => commands.libraryUndoSort(folderId),
		undoSongs: () => commands.libraryUndoSongs(),
		remove: (folderId, entryIds) => commands.libraryRemove(folderId, entryIds),
		removeFromLibrary: (folderId, entryIds) =>
			commands.libraryRemoveFromLibrary(folderId, entryIds),
		createFolder: (parentId, name) => commands.libraryCreateFolder(parentId, name),
		renameFolder: (folderId, name, onClash) =>
			commands.libraryRenameFolder(folderId, name, onClash),
		moveFolder: (folderId, parentId, line, onClash) =>
			commands.libraryMoveFolder(folderId, parentId, line, onClash),
		sortFolders: (parentId) => commands.librarySortFolders(parentId),
		undoFolders: () => commands.libraryUndoFolders(),
		deleteFolder: (folderId) => commands.libraryDeleteFolder(folderId),
		loadSong: (songId) => commands.deckLoad(songId),
		dragSongs: (folderId, entryIds) =>
			new SongDrag(() => commands.librarySongIds(folderId, entryIds)),
		checkFiles: (songIds) => commands.libraryCheck(songIds),
		checkAllFiles: () => commands.libraryCheckAll(),
		locate: (folderId, entryId, path) => commands.libraryLocate(folderId, entryId, path),
		deleteFromDevice: (items, permanently) => commands.libraryDeleteFromDevice(items, permanently),
		saveOpenFolder: (folderId) => {
			saves
				.saveSettings({ folderId })
				.catch((err) => console.warn('cannot keep the open folder', err));
		},
		stopAskingBeforeRemoving: () => saves.saveSingletonSetting(ASK_BEFORE_REMOVING, false),
		onImports: (listener) =>
			store.onState(LIBRARY_INSTANCE, LIBRARY_INTERFACE, (state) =>
				listener(readLibrary(state).imports)
			),
		onDrop: (listener) =>
			store.onEvent('host', FILE_DROP_INTERFACE, 'dropped', (payload) => {
				const dropped = readDropped(payload);
				if (dropped) listener(dropped);
			})
	};

	// The window keeps the folder it opens, so the saved one only counts at the start.
	const startFolderId = untrack(() => {
		const saved = parseSettings(moduleWindow.settingsJson).folderId;
		return typeof saved === 'string' ? saved : ALL_MEDIA;
	});

	const library = $derived(readLibrary(store.state(LIBRARY_INSTANCE, LIBRARY_INTERFACE)));
	const dragOver = $derived(readOver(store.state('host', FILE_DROP_INTERFACE)));
	const askBeforeRemoving = $derived(
		store.state('host', 'streamline:settings@1')?.[ASK_BEFORE_REMOVING] !== false
	);
	const compact = $derived(saves.settingValue(COMPACT_VIEW) === true);
</script>

<Library
	revision={library.revision}
	imports={library.imports}
	fileCheck={library.fileCheck}
	undoSortFolderId={library.undoSortFolderId}
	undoFolders={library.undoFolders}
	undoSongs={library.undoSongs}
	folders={library.folders}
	{askBeforeRemoving}
	{startFolderId}
	{dragOver}
	{inFocus}
	{compact}
	{host}
	{showToast}
/>
