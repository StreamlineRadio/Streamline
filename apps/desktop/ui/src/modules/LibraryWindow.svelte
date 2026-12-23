<script lang="ts">
	import {
		ALL_MEDIA,
		LIBRARY_INSTANCE,
		LIBRARY_INTERFACE,
		Library,
		readLibrary,
		type LibraryHost
	} from '@streamline/module-library';
	import { commands } from '../lib/bindings';
	import { FILE_DROP_INTERFACE, readDropped, readOver } from '../lib/file-drop';
	import type { HostStore } from '../lib/store.svelte';
	import { m } from '../paraglide/messages.js';

	/** The extensions the decoders play, as the host adds them. */
	const SONG_EXTENSIONS = ['mp3', 'aac', 'm4a', 'flac', 'ogg', 'opus', 'wav'];

	let { store, inFocus = true }: { store: HostStore; inFocus?: boolean } = $props();

	/** A song loads into the deck the host picks, so the Library names none. */
	const host: LibraryHost = {
		pickFiles: () =>
			commands.pickFiles([{ name: m.library_song_files(), extensions: SONG_EXTENSIONS }], true),
		pickFolders: () => commands.pickFolders(true),
		page: (text, offset) => commands.libraryPage(text, offset),
		add: async (paths, beforeEntryId) => (await commands.libraryAdd(paths, beforeEntryId)).skipped,
		stopImport: (importId) => commands.libraryStopImport(importId),
		entryIds: (text, offset, count) => commands.libraryEntryIds(text, offset, count),
		move: (entryIds, line) => commands.libraryMove(entryIds, line),
		sort: (field, direction) => commands.librarySort(field, direction),
		undoSort: () => commands.libraryUndoSort(),
		remove: (entryIds) => commands.libraryRemove(entryIds),
		loadSong: (songId) => commands.deckLoad(songId),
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

	const library = $derived(readLibrary(store.state(LIBRARY_INSTANCE, LIBRARY_INTERFACE)));
	const dragOver = $derived(readOver(store.state('host', FILE_DROP_INTERFACE)));
</script>

<Library
	revision={library.revision}
	imports={library.imports}
	canUndoSort={library.undoSortFolderId === ALL_MEDIA}
	{dragOver}
	{inFocus}
	{host}
/>
