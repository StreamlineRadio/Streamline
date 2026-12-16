<script lang="ts">
	import {
		LIBRARY_INTERFACE,
		Library,
		SCAN_INTERFACE,
		readLibrary,
		readScan,
		type LibraryHost
	} from '@streamline/module-library';
	import { commands } from '../lib/bindings';
	import type { HostStore } from '../lib/store.svelte';

	let { store }: { store: HostStore } = $props();

	/** Inc 1 has one deck, so that is the one a song loads into. */
	const host: LibraryHost = {
		pickFolders: () => commands.pickFolders(true),
		addFolder: (path) => commands.libraryAddFolder(path),
		removeFolder: (path) => commands.libraryRemoveFolder(path),
		scanFolder: (path) => commands.libraryScanFolder(path),
		search: (text) => commands.librarySearch(text),
		loadSong: (songId) => commands.deckLoad(songId)
	};

	const library = $derived(readLibrary(store.state('host', LIBRARY_INTERFACE)));
	const folders = $derived(
		library.folders.map((path) => ({ path, scan: readScan(store.state(path, SCAN_INTERFACE)) }))
	);
</script>

<Library {folders} revision={library.revision} {host} />
