<script lang="ts">
	import { untrack } from 'svelte';
	import {
		faCircleExclamation,
		faFileCirclePlus,
		faFolderPlus,
		faXmark
	} from '@fortawesome/free-solid-svg-icons';
	import { FontAwesomeIcon } from '@fortawesome/svelte-fontawesome';
	import { IconButton, SongRow } from '@streamline/components';
	import { ROW_HEIGHT, edgeSpeed, lineAt } from './drop-spot';
	import { formatDuration } from './duration';
	import { ImportTracker, type FinishedImport } from './import-tracker';
	import { ItemPages } from './item-pages.svelte';
	import { m } from './paraglide/messages.js';
	import { getLocale } from './paraglide/runtime.js';
	import type { Dropped, ImportProgress, LibraryHost, LibraryItem, Position } from './types';
	import { addErrorTexts, loadErrorText } from './words';

	interface Props {
		/** Changes whenever the list may hold other items than before. */
		revision: number;
		/** The adds that run or wait. */
		imports: ImportProgress[];
		/** Where files from the file manager are while they are dragged over the app, if they are. */
		dragOver: Position | null;
		host: LibraryHost;
	}

	const { revision, imports, dragOver, host }: Props = $props();

	/** Rows drawn above and below the ones in view, so a scroll shows no gaps before the rows fill in. */
	const OVERSCAN = 5;

	type Message = { text: string; isError: boolean };
	/** Where files dropped now would land: at a line of the list, or at the bottom of it. */
	type Target = { kind: 'line'; line: number; beforeEntryId: number | null } | { kind: 'outline' };

	const pages = new ItemPages((text, offset) => host.page(text, offset));
	const tracker = new ImportTracker(showFinished);
	const numbers = new Intl.NumberFormat(getLocale());

	let searchText = $state('');
	/** What the last thing the user did said, until they dismiss it or do the next thing. */
	let messages = $state<Message[]>([]);
	let isPicking = $state(false);
	let root = $state<HTMLElement>();
	let listElement = $state<HTMLElement>();
	let scrollTop = $state(0);
	let listHeight = $state(0);
	let shownRevision = untrack(() => revision);

	const total = $derived(pages.total ?? 0);
	const hasSearchText = $derived(searchText.trim() !== '');
	const firstRow = $derived(Math.max(0, Math.floor(scrollTop / ROW_HEIGHT) - OVERSCAN));
	const lastRowInView = $derived(Math.ceil((scrollTop + listHeight) / ROW_HEIGHT) + OVERSCAN);
	const rows = $derived(
		Array.from(
			{ length: Math.max(0, Math.min(lastRowInView, total - 1) - firstRow + 1) },
			(_, i) => firstRow + i
		)
	);
	/** At least as tall as the list, so the line at the bottom of a short list is in it. */
	const contentHeight = $derived(Math.max(total * ROW_HEIGHT, listHeight));

	const importShown = $derived(imports.find((add) => add.state === 'adding') ?? imports[0]);
	const importProblems = $derived(
		imports.flatMap((add) =>
			add.state === 'diskMissing'
				? [m.library_disk_missing()]
				: add.state === 'failed'
					? [m.library_import_failed()]
					: []
		)
	);
	const problemMessages = $derived<Message[]>(
		[...(pages.failed ? [m.library_list_failed()] : []), ...new Set(importProblems)].map(
			(text) => ({ text, isError: true })
		)
	);
	const statusText = $derived.by(() => {
		if (!importShown) {
			return pages.total === undefined
				? ''
				: m.library_song_count({ count: total, total: numbers.format(total) });
		}
		const progress =
			importShown.state !== 'adding'
				? m.library_adding_waiting()
				: importShown.total === null
					? m.library_adding_counting()
					: m.library_adding_progress({
							done: numbers.format(importShown.done),
							total: numbers.format(importShown.total)
						});
		return imports.length > 1
			? `${progress} · ${m.library_more_adds({ count: imports.length - 1 })}`
			: progress;
	});

	const target = $derived.by<Target | null>(() => {
		void scrollTop;
		return dragOver ? targetAt(dragOver) : null;
	});
	const scrollSpeed = $derived.by(() => {
		if (!dragOver || !listElement || target === null) return 0;
		const rect = listElement.getBoundingClientRect();
		return isInside(dragOver, rect) ? edgeSpeed(dragOver.y, rect.top, rect.bottom) : 0;
	});

	$effect(() => {
		const lastRow =
			pages.total === undefined
				? lastRowInView
				: Math.min(lastRowInView, Math.max(pages.total - 1, 0));
		pages.show(firstRow, Math.max(firstRow, lastRow));
	});

	// The host store changes many times a second, and a prop of it tells so even when its value is
	// the same. Only a real change of the revision lists again.
	$effect(() => {
		if (revision === shownRevision) return;
		shownRevision = revision;
		untrack(() => pages.refresh());
	});

	$effect(() => host.onImports((current) => tracker.update(current)));
	$effect(() => host.onDrop(handleDrop));

	$effect(() => {
		const element = listElement;
		if (scrollSpeed === 0 || !element) return;
		const timer = setInterval(() => {
			element.scrollTop += scrollSpeed;
		}, 16);
		return () => clearInterval(timer);
	});

	function observeHeight(element: HTMLElement) {
		listHeight = element.clientHeight;
		const observer = new ResizeObserver(() => (listHeight = element.clientHeight));
		observer.observe(element);
		return () => observer.disconnect();
	}

	function search() {
		pages.search(searchText);
		if (listElement) listElement.scrollTop = 0;
		scrollTop = 0;
	}

	const isInside = (position: Position, rect: DOMRect) =>
		position.x >= rect.left &&
		position.x < rect.right &&
		position.y >= rect.top &&
		position.y < rect.bottom;

	/** What dropping files at `position` does, or `null` when it is not over this window. */
	function targetAt(position: Position): Target | null {
		const under = document.elementFromPoint(position.x, position.y);
		if (!root || !listElement || !under || !root.contains(under)) return null;
		const rect = listElement.getBoundingClientRect();
		if (hasSearchText || !isInside(position, rect)) return { kind: 'outline' };
		const line = lineAt(position.y, rect.top, listElement.scrollTop, total);
		const itemBelow = line < total ? pages.itemAt(line) : undefined;
		if (line < total && !itemBelow) return { kind: 'outline' };
		return { kind: 'line', line, beforeEntryId: itemBelow?.entryId ?? null };
	}

	function handleDrop({ paths, x, y }: Dropped) {
		const spot = targetAt({ x, y });
		if (!spot || paths.length === 0) return;
		messages = [];
		void add(paths, spot.kind === 'line' ? spot.beforeEntryId : null);
	}

	async function pickAndAdd(pick: () => Promise<string[]>) {
		messages = [];
		isPicking = true;
		let paths: string[] = [];
		try {
			paths = await pick();
		} catch (err) {
			console.warn('cannot pick files', err);
			messages = [{ text: m.library_pick_failed(), isError: true }];
		} finally {
			isPicking = false;
		}
		if (paths.length > 0) await add(paths, null);
	}

	const add = (paths: string[], beforeEntryId: number | null) =>
		host.add(paths, beforeEntryId).catch((err) => {
			messages = addErrorTexts(err).map((text) => ({ text, isError: true }));
		});

	function stop(importId: number) {
		tracker.stopped(importId);
		host.stopImport(importId).catch((err) => {
			tracker.notStopped(importId);
			messages = addErrorTexts(err).map((text) => ({ text, isError: true }));
		});
	}

	function showFinished({ total: added, alreadyThere }: FinishedImport) {
		if (added === 0) {
			messages = [{ text: m.library_nothing_found(), isError: false }];
		} else if (alreadyThere > 0 && added !== null) {
			const wording =
				alreadyThere === added ? m.library_all_already_there : m.library_already_there;
			messages = [
				{
					text: wording({ count: alreadyThere, total: numbers.format(added) }),
					isError: false
				}
			];
		}
	}

	async function load(item: LibraryItem) {
		messages = [];
		await host.loadSong(item.songId).catch((err) => {
			messages = [{ text: loadErrorText(err, item.title), isError: true }];
		});
	}

	const missingTitle = (item: LibraryItem) => `${m.library_missing()}\n${item.path}`;
</script>

<div
	bind:this={root}
	class="flex h-full min-h-0 w-full flex-col gap-1.5 overflow-y-auto bg-primary-950 p-1.5 text-primary-100"
>
	<div class="flex shrink-0 items-center gap-1.5">
		<input
			type="search"
			aria-label={m.library_search()}
			placeholder={m.library_search_placeholder()}
			class="form-input min-w-0 flex-1"
			bind:value={searchText}
			oninput={search}
		/>
		<IconButton
			icon={faFileCirclePlus}
			title={m.library_add_files()}
			size="sm"
			disabled={isPicking}
			onclick={() => pickAndAdd(host.pickFiles)}
		/>
		<IconButton
			icon={faFolderPlus}
			title={m.library_add_folder()}
			size="sm"
			disabled={isPicking}
			onclick={() => pickAndAdd(host.pickFolders)}
		/>
	</div>

	<div
		bind:this={listElement}
		data-library-list
		class={[
			'relative min-h-0 flex-1 overflow-y-auto rounded',
			target?.kind === 'outline' && 'ring-2 ring-secondary-500'
		]}
		onscroll={(event) => (scrollTop = event.currentTarget.scrollTop)}
		{@attach observeHeight}
	>
		<ul aria-label={m.library_songs()} class="relative" style:height="{contentHeight}px">
			{#each rows as index (index)}
				{@const item = pages.itemAt(index)}
				<!-- h-11 is ROW_HEIGHT -->
				<li
					class="absolute inset-x-0 h-11 [&>button]:h-full"
					style:top="{index * ROW_HEIGHT}px"
					aria-setsize={total}
					aria-posinset={index + 1}
				>
					{#if item}
						<SongRow
							title={item.missing ? missingTitle(item) : item.path}
							onactivate={() => load(item)}
						>
							<span class={['flex min-w-0 flex-1 flex-col', item.missing && 'opacity-50']}>
								<span class="truncate text-sm">{item.title}</span>
								{#if item.artist || item.album}
									<span class="truncate text-xs text-primary-300">
										{[item.artist, item.album].filter(Boolean).join(' · ')}
									</span>
								{/if}
							</span>
							{#if item.missing}
								<span role="img" aria-label={m.library_missing()} class="shrink-0 text-danger-400">
									<FontAwesomeIcon icon={faCircleExclamation} />
								</span>
							{/if}
							{#if item.durationSec != null}
								<span
									class={[
										'shrink-0 font-mono text-xs text-primary-200 tabular-nums',
										item.missing && 'opacity-50'
									]}
								>
									{formatDuration(item.durationSec)}
								</span>
							{/if}
						</SongRow>
					{/if}
				</li>
			{/each}
			{#if target?.kind === 'line'}
				<div
					data-drop-line
					class="pointer-events-none absolute inset-x-0 z-10 h-0.5 -translate-y-1/2 bg-secondary-500"
					style:top="{target.line * ROW_HEIGHT}px"
				></div>
			{/if}
		</ul>
		{#if pages.total === 0}
			<div
				class="pointer-events-none absolute inset-0 flex flex-col items-center justify-center gap-1 p-2 text-center"
			>
				{#if hasSearchText}
					<p class="text-xs text-primary-300">{m.library_no_matches()}</p>
				{:else}
					<p class="text-sm font-medium text-primary-200">{m.library_empty_title()}</p>
					<p class="text-xs text-primary-300">
						{imports.length > 0 ? m.library_empty_adding() : m.library_empty_hint()}
					</p>
				{/if}
			</div>
		{/if}
	</div>

	<div class="flex shrink-0 items-start gap-1">
		<div
			role="status"
			class="h-8 min-w-0 flex-1 overflow-y-auto rounded border border-primary-800 bg-primary-900 px-1.5 py-0.5 text-xs leading-tight wrap-anywhere"
		>
			{#each [...problemMessages, ...messages] as message, index (index)}
				<p class={message.isError ? 'text-danger-300' : 'text-primary-200'}>{message.text}</p>
			{/each}
		</div>
		<div class="h-6 w-6 shrink-0">
			{#if messages.length > 0}
				<IconButton
					icon={faXmark}
					title={m.library_dismiss()}
					size="xs"
					onclick={() => (messages = [])}
				/>
			{/if}
		</div>
	</div>

	<div data-library-status class="flex h-6 shrink-0 items-center gap-1.5 text-xs text-primary-300">
		<p class="min-w-0 flex-1 truncate" title={statusText}>{statusText}</p>
		<div class="flex h-6 w-16 shrink-0 items-center justify-end">
			{#if importShown}
				<button
					type="button"
					class="h-6 rounded border border-primary-700 bg-primary-800 px-2 text-xs text-primary-100 hover:bg-primary-700 focus-visible:ring-2 focus-visible:ring-secondary-400 focus-visible:outline-none"
					onclick={() => stop(importShown.id)}
				>
					{m.library_stop()}
				</button>
			{/if}
		</div>
	</div>
</div>
