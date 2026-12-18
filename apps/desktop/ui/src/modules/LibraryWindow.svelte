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

	let { store }: { store: HostStore } = $props();

	/** Inc 1 has one deck, so that is the one a song loads into. */
	const host: LibraryHost = {
		pickFiles: () =>
			commands.pickFiles([{ name: m.library_song_files(), extensions: SONG_EXTENSIONS }], true),
		pickFolders: () => commands.pickFolders(true),
		page: (text, offset) => commands.libraryPage(ALL_MEDIA, text, offset),
		add: async (paths, beforeEntryId) =>
			(
				await commands.libraryAdd({
					paths,
					folderId: ALL_MEDIA,
					beforeEntryId,
					keepSubfolders: false,
					choices: []
				})
			).skipped,
		stopImport: (importId) => commands.libraryStopImport(importId),
		entryIds: (text, offset, count) => commands.libraryEntryIds(ALL_MEDIA, text, offset, count),
		move: (entryIds, line) => commands.libraryMove(ALL_MEDIA, entryIds, ALL_MEDIA, line),
		sort: (field, direction) => commands.librarySort(ALL_MEDIA, field, direction),
		undoSort: () => commands.libraryUndoSort(ALL_MEDIA),
		remove: (entryIds) => commands.libraryRemove(ALL_MEDIA, entryIds),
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
	{host}
/>
