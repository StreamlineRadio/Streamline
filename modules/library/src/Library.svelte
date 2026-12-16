<script lang="ts">
	import { untrack } from 'svelte';
	import { faFolderPlus, faXmark } from '@fortawesome/free-solid-svg-icons';
	import { IconButton, SongRow } from '@streamline/components';
	import { formatDuration } from './duration';
	import FolderList from './FolderList.svelte';
	import { m } from './paraglide/messages.js';
	import { getLocale } from './paraglide/runtime.js';
	import { SongSearch } from './song-search.svelte';
	import type { Folder, LibraryHost, Song } from './types';
	import { folderErrorText, loadErrorText } from './words';

	interface Props {
		folders: Folder[];
		/** Changes whenever a search may find other songs than before. */
		revision: number;
		host: LibraryHost;
	}

	const { folders, revision, host }: Props = $props();

	const search = new SongSearch((text) => host.search(text));
	/**
	 * Why the last thing the user asked for didn't happen, until it is dismissed. Adding folders can
	 * fail for more than one.
	 */
	let errors = $state<string[]>([]);
	let isPicking = $state(false);

	const numbers = new Intl.NumberFormat(getLocale());
	const emptyText = $derived.by(() => {
		if (search.text.trim() !== '') return m.library_no_matches();
		if (folders.length === 0) return m.library_empty_hint();
		if (folders.some((folder) => folder.scan !== null)) return m.library_empty_scanning();
		return m.library_empty_folders();
	});

	// The host store changes many times a second, and a prop of it tells so even when its value is
	// the same. A derived value only passes on a real change.
	const songsRevision = $derived(revision);

	$effect(() => {
		void songsRevision;
		untrack(() => search.refresh());
	});

	async function addFolders() {
		errors = [];
		isPicking = true;
		try {
			for (const path of await host.pickFolders()) await addFolder(path);
		} catch (err) {
			console.warn('cannot pick a folder', err);
			errors.push(m.library_pick_failed());
		} finally {
			isPicking = false;
		}
	}

	const addFolder = (path: string) =>
		host.addFolder(path).catch((err) => {
			errors.push(folderErrorText(err, path, m.library_add_failed({ path })));
		});

	async function scanFolder(path: string) {
		errors = [];
		await host.scanFolder(path).catch((err) => {
			errors.push(folderErrorText(err, path, m.library_scan_failed({ path })));
		});
	}

	async function removeFolder(path: string) {
		errors = [];
		await host.removeFolder(path).catch((err) => {
			errors.push(folderErrorText(err, path, m.library_remove_failed({ path })));
		});
	}

	async function load(song: Song) {
		errors = [];
		await host.loadSong(song.id).catch((err) => {
			errors.push(loadErrorText(err, song.title));
		});
	}
</script>

<div
	class="flex h-full min-h-0 w-full flex-col gap-1.5 overflow-y-auto bg-primary-950 p-1.5 text-primary-100"
>
	<div class="flex shrink-0 items-center gap-1.5">
		<input
			type="search"
			aria-label={m.library_search()}
			placeholder={m.library_search_placeholder()}
			class="form-input min-w-0 flex-1"
			bind:value={search.text}
			oninput={() => search.refresh()}
		/>
		<IconButton
			icon={faFolderPlus}
			title={m.library_add_folder()}
			size="sm"
			disabled={isPicking}
			onclick={addFolders}
		/>
	</div>

	{#if folders.length > 0}
		<div class="max-h-1/3 shrink-0 overflow-y-auto">
			<FolderList {folders} onscan={scanFolder} onremove={removeFolder} />
		</div>
	{/if}

	{#if errors.length > 0}
		<div
			role="alert"
			class="flex shrink-0 items-center gap-1 rounded border border-danger-800 bg-danger-950 py-0.5 pl-1.5 text-xs leading-tight text-danger-200"
		>
			<div class="max-h-24 min-w-0 flex-1 overflow-y-auto wrap-anywhere">
				{#each errors as error, index (index)}
					<p>{error}</p>
				{/each}
			</div>
			<IconButton
				icon={faXmark}
				title={m.library_dismiss()}
				size="xs"
				onclick={() => (errors = [])}
			/>
		</div>
	{/if}

	{#if search.failed}
		<p class="px-2 text-xs text-danger-300">{m.library_search_failed()}</p>
	{/if}

	{#if search.page}
		{@const { songs, total } = search.page}
		{#if songs.length > 0}
			<ul aria-label={m.library_songs()} class="min-h-24 flex-1 overflow-y-auto">
				{#each songs as song (song.id)}
					<li>
						<SongRow title={song.path} onactivate={() => load(song)}>
							<span class="flex min-w-0 flex-1 flex-col">
								<span class="truncate text-sm">{song.title}</span>
								{#if song.artist || song.album}
									<span class="truncate text-xs text-primary-300">
										{[song.artist, song.album].filter(Boolean).join(' · ')}
									</span>
								{/if}
							</span>
							{#if song.durationSec !== null}
								<span class="shrink-0 font-mono text-xs text-primary-200 tabular-nums">
									{formatDuration(song.durationSec)}
								</span>
							{/if}
						</SongRow>
					</li>
				{/each}
			</ul>
			<p role="status" class="shrink-0 px-2 text-xs text-primary-300">
				{songs.length < total
					? m.library_song_count_capped({
							shown: numbers.format(songs.length),
							total: numbers.format(total)
						})
					: m.library_song_count({ count: total, total: numbers.format(total) })}
			</p>
		{:else}
			<div class="flex flex-1 flex-col items-center justify-center gap-1 p-2 text-center">
				{#if folders.length === 0}
					<p class="text-sm font-medium text-primary-200">{m.library_empty_title()}</p>
				{/if}
				<p class="text-xs text-primary-300">{emptyText}</p>
			</div>
		{/if}
	{/if}
</div>
