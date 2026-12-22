<script lang="ts">
	import { tick, untrack } from 'svelte';
	import { on } from 'svelte/events';
	import {
		faCircleExclamation,
		faEllipsisVertical,
		faFileCirclePlus,
		faFolderPlus
	} from '@fortawesome/free-solid-svg-icons';
	import { FontAwesomeIcon } from '@fortawesome/svelte-fontawesome';
	import { ContextMenu, IconButton, Modal, SongRow, type MenuItem } from '@streamline/components';
	import { ROW_HEIGHT, edgeSpeed, isNoMove, lineAt } from './drop-spot';
	import { formatDuration } from './duration';
	import { ImportTracker, type FinishedImport } from './import-tracker';
	import { ItemPages, PAGE_SIZE } from './item-pages.svelte';
	import Messages from './Messages.svelte';
	import { m } from './paraglide/messages.js';
	import { getLocale } from './paraglide/runtime.js';
	import { dragRows, type RowDragHandlers } from './reorder-drag';
	import { Selection } from './selection.svelte';
	import type {
		Dropped,
		ImportProgress,
		LibraryHost,
		LibraryItem,
		Notice,
		Position,
		SortDirection,
		SortField
	} from './types';
	import {
		addErrorTexts,
		changeErrorText,
		loadErrorText,
		skippedTexts,
		unreadableText
	} from './words';

	interface Props {
		/** Changes whenever the list may hold other items than before. */
		revision: number;
		/** The adds that run or wait. */
		imports: ImportProgress[];
		/** The last sort of the list can be undone. */
		canUndoSort: boolean;
		/** Where files from the file manager are while they are dragged over the app, if they are. */
		dragOver: Position | null;
		/**
		 * The user works in this window, also in its title bar, a menu or a dialog of it. The keys for
		 * the selection then work wherever the focus is, so a host with more windows has to say this.
		 */
		inFocus?: boolean;
		host: LibraryHost;
	}

	const { revision, imports, canUndoSort, dragOver, inFocus = true, host }: Props = $props();

	/** Rows drawn above and below the ones in view, so a scroll shows no gaps before the rows fill in. */
	const OVERSCAN = 5;
	/** More entries than a list holds: the host answers with the ones there are. */
	const EVERY_ENTRY = 2 ** 32 - 1;
	/** How often a move looks again at the list after waiting for the host, as the list may change while it waits. */
	const MOVE_ATTEMPTS = 3;
	/** The keys that scroll the list or press a row, which do nothing while songs are dragged. */
	const KEYS_PAUSED_BY_DRAG = ['ArrowDown', 'ArrowUp', 'PageUp', 'PageDown', 'Home', 'End', ' '];

	/** The fields "Sort all" sorts by, in the order of the menu. In All media both dates are one, so it has one "Date added". */
	const SORT_FIELDS: { field: SortField; label: () => string }[] = [
		{ field: 'title', label: () => m.library_sort_title() },
		{ field: 'artist', label: () => m.library_sort_artist() },
		{ field: 'album', label: () => m.library_sort_album() },
		{ field: 'length', label: () => m.library_sort_length() },
		{ field: 'fileName', label: () => m.library_sort_file_name() },
		{ field: 'dateAddedToLibrary', label: () => m.library_sort_date_added() }
	];
	/** A selected song and the row it is in. */
	type SelectedRow = { index: number; entryId: number };

	/** Where files dropped now would land: at a line of the list, or at the bottom of it. */
	type Target = { kind: 'line'; line: number; beforeEntryId: number | null } | { kind: 'outline' };

	const pages = new ItemPages((text, offset) => host.page(text, offset));
	const tracker = new ImportTracker(showFinished, showUnreadable);
	const selection = new Selection();
	const numbers = new Intl.NumberFormat(getLocale());

	let searchText = $state('');
	/** What the last thing the user did said, until they dismiss it or do the next thing. */
	let messages = $state<Notice[]>([]);
	let nextNoticeId = 0;
	let isPicking = $state(false);
	let root = $state<HTMLElement>();
	let listElement = $state<HTMLElement>();
	let scrollTop = $state(0);
	let listHeight = $state(0);
	let shownRevision = untrack(() => revision);
	/** Where the menu is, and whether it is the one of a row, which can also remove. */
	let menu = $state<{ at: Position; ofRow: boolean }>();
	/** What had the focus when the menu opened, which gets it back when the menu is done. */
	let menuOpener: Element | null = null;
	/** The menu was open when the pointer went down on its button, which closed it. */
	let menuWasOpenAtPress = false;
	/** The entries the user is asked about removing. */
	let removing = $state<number[]>();
	/** The songs that are dragged, as selected when the drag started, and where the pointer is. */
	let dragging = $state.raw<{ at: Position; entryIds: number[] }>();
	/** The click that ends a drag is not a click on a row. */
	let ignoreClick = false;
	/** A move with the keys is on its way. A key held down must not start the next from rows that have not moved yet. */
	let isMovingWithKeys = false;
	/** The song the user last clicked or moved the focus to, which the arrow keys go on from when no song has the focus. */
	let lastSongId: number | null = null;
	/**
	 * Counts what the user does in the window. A move or a selection that waits for the host was meant
	 * for the list as it was, so it gives up when this has changed, also when the selection did not.
	 */
	let inputCount = 0;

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
	const problems = $derived([
		...(pages.failed ? [m.library_list_failed()] : []),
		...new Set(importProblems)
	]);
	const listStatus = $derived.by(() => {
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
	const statusText = $derived(
		selection.size > 0
			? [m.library_selected({ total: numbers.format(selection.size) }), listStatus]
					.filter(Boolean)
					.join(' · ')
			: listStatus
	);
	const menuItems = $derived.by<MenuItem[]>(() => {
		const listItems: MenuItem[] = [
			{ label: m.library_select_all(), disabled: total === 0, onselect: selectAll },
			{
				label: m.library_sort_all(),
				disabled: total === 0 || hasSearchText,
				items: SORT_FIELDS.map(({ field, label }) => ({
					label: label(),
					items: [
						{ label: m.library_sort_ascending(), onselect: () => sort(field, 'ascending') },
						{ label: m.library_sort_descending(), onselect: () => sort(field, 'descending') }
					]
				}))
			}
		];
		if (!menu?.ofRow) return listItems;
		return [
			{ label: m.library_remove(), destructive: true, onselect: askToRemove },
			{ ...listItems[0], separator: true },
			...listItems.slice(1)
		];
	});

	/** Where the files from the file manager or the songs of the list are dragged now, if they are. */
	const pointer = $derived(dragging?.at ?? dragOver);
	const target = $derived.by<Target | null>(() => {
		void scrollTop;
		return pointer ? targetAt(pointer) : null;
	});
	const scrollSpeed = $derived.by(() => {
		if (!pointer || !listElement || target === null) return 0;
		const rect = listElement.getBoundingClientRect();
		return isInside(pointer, rect) ? edgeSpeed(pointer.y, rect.top, rect.bottom) : 0;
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
		// The scroll event waits for the next frame, which can come several ticks late. The line
		// and the rows follow the list right away.
		const timer = setInterval(() => {
			element.scrollTop += scrollSpeed;
			scrollTop = element.scrollTop;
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
		selection.clear();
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

	function say(texts: string[], isError: boolean) {
		messages = [...messages, ...texts.map((text) => ({ id: nextNoticeId++, text, isError }))];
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
			say([m.library_pick_failed()], true);
		} finally {
			isPicking = false;
		}
		if (paths.length > 0) await add(paths, null);
	}

	const add = (paths: string[], beforeEntryId: number | null) =>
		host
			.add(paths, beforeEntryId)
			.then((skipped) => say(skippedTexts(skipped), true))
			.catch((err) => say(addErrorTexts(err), true));

	function stop(importId: number) {
		tracker.stopped(importId);
		host.stopImport(importId).catch((err) => {
			tracker.notStopped(importId);
			say(addErrorTexts(err), true);
		});
	}

	function showUnreadable(folders: string[]) {
		say([unreadableText(folders)], true);
	}

	function showFinished({ total: added, alreadyThere }: FinishedImport) {
		if (added === 0) {
			say([m.library_nothing_found()], false);
		} else if (alreadyThere > 0 && added !== null) {
			const wording =
				alreadyThere === added ? m.library_all_already_there : m.library_already_there;
			say([wording({ count: alreadyThere, total: numbers.format(added) })], false);
		}
	}

	async function load(item: LibraryItem) {
		messages = [];
		await host.loadSong(item.songId).catch((err) => {
			say([loadErrorText(err, item.title)], true);
		});
	}

	const missingTitle = (item: LibraryItem) => `${m.library_missing()}\n${item.path}`;

	/** The entries of the rows from `first` to `last`, if the pages that are there hold all of them. */
	function knownEntryIds(first: number, last: number): number[] | undefined {
		const known: number[] = [];
		for (let index = first; index <= last; index++) {
			const entryId = pages.itemAt(index)?.entryId;
			if (entryId === undefined) return undefined;
			known.push(entryId);
		}
		return known;
	}

	/** The entries of the rows from `first` to `last`, from the pages that are there or else from the host. */
	async function entryIdsBetween(first: number, last: number): Promise<number[] | undefined> {
		const known = knownEntryIds(first, last);
		if (known) return known;
		try {
			return await host.entryIds(searchText, first, last - first + 1);
		} catch (err) {
			console.warn('cannot select the songs', err);
			say([changeErrorText(err, m.library_select_failed())], true);
			return undefined;
		}
	}

	async function select(
		index: number,
		item: LibraryItem,
		{ range, additive }: { range: boolean; additive: boolean }
	) {
		const previousSongId = lastSongId;
		lastSongId = item.entryId;
		if (range && selection.anchor !== null) {
			const change = selection.expectChange();
			const input = inputCount;
			const found = await rangeTo(index, item, previousSongId);
			if (found && selection.version === change && input === inputCount) {
				selection.range(found.entryIds, additive, found.anchorId);
			}
		} else if (additive) {
			selection.toggle(item.entryId);
		} else {
			selection.only(item.entryId);
		}
	}

	/**
	 * The entries from the song a range started at to `item`, and the entry that range starts at. The
	 * rows come from the pages when they hold the whole range. Otherwise both songs are looked up by
	 * their entry in the list as the host has it when it answers, so no row that was read before the
	 * wait is used after it. When the song the range started at is gone, the range starts at the song
	 * last clicked or moved to, and the next range starts there too.
	 */
	async function rangeTo(
		index: number,
		item: LibraryItem,
		previousSongId: number | null
	): Promise<{ entryIds: number[]; anchorId: number } | undefined> {
		const anchorId = selection.anchor;
		if (anchorId === null) return undefined;
		const anchorRow = pages.indexOf(anchorId);
		const known =
			anchorRow === undefined
				? undefined
				: knownEntryIds(Math.min(anchorRow, index), Math.max(anchorRow, index));
		if (known) return { entryIds: known, anchorId };
		const everyEntry = await entryIdsBetween(0, total - 1);
		if (!everyEntry) return undefined;
		const startId =
			[anchorId, previousSongId].find(
				(entryId): entryId is number => entryId !== null && everyEntry.includes(entryId)
			) ?? item.entryId;
		const start = everyEntry.indexOf(startId);
		const target = everyEntry.indexOf(item.entryId);
		if (target === -1) return undefined;
		return {
			entryIds: everyEntry.slice(Math.min(start, target), Math.max(start, target) + 1),
			anchorId: startId
		};
	}

	function clickRow(event: MouseEvent, index: number, item: LibraryItem) {
		if (ignoreClick) return;
		void select(index, item, {
			range: event.shiftKey,
			additive: event.ctrlKey || event.metaKey
		});
	}

	async function selectAll() {
		if (total === 0) return;
		const change = selection.expectChange();
		const input = inputCount;
		const entryIds = await entryIdsBetween(0, total - 1);
		if (entryIds && selection.version === change && input === inputCount) {
			selection.selectAll(entryIds);
		}
	}

	/** The way an arrow key without Alt goes: 1 for down, -1 for up, and 0 for any other key. */
	function arrowStep(event: KeyboardEvent): 1 | -1 | 0 {
		if (event.altKey) return 0;
		return event.key === 'ArrowDown' ? 1 : event.key === 'ArrowUp' ? -1 : 0;
	}

	/** The row beside the song, from the pages that are there: `undefined` when they don't have the song. Without a song it is the first row. */
	function rowBeside(songId: number | null, step: number): number | undefined {
		if (songId === null) return 0;
		const row = pages.indexOf(songId);
		return row === undefined ? undefined : row + step;
	}

	/** Moves from the song one place up or down, unless that is past the first or last song, where the key is left alone. */
	function startMove(event: KeyboardEvent, songId: number | null, step: 1 | -1) {
		const row = rowBeside(songId, step);
		if (row !== undefined && !(row >= 0 && row < total)) return;
		event.preventDefault();
		void moveFocus(event, songId, step);
	}

	/**
	 * Moves the focus from the song to the song beside it, and selects that song unless Ctrl or Cmd is
	 * held. Without a song, or when the song is gone, it goes to the first song. What the pages lack,
	 * the host gives: where the song is, and the page of the song beside it, for which the list scrolls
	 * there. Rows are read again by entry after each wait, and any input of the user in the window
	 * during a wait ends the move.
	 */
	async function moveFocus(event: KeyboardEvent, songId: number | null, step: 1 | -1) {
		const { ctrlKey, metaKey, shiftKey } = event;
		const input = inputCount;
		let from = songId;
		for (let attempt = 0; attempt < MOVE_ATTEMPTS; attempt++) {
			let row = rowBeside(from, step);
			const nextItem = row === undefined ? undefined : pages.itemAt(row);
			if (row !== undefined && nextItem) {
				void focusRow(row);
				if (ctrlKey || metaKey) lastSongId = nextItem.entryId;
				else void select(row, nextItem, { range: shiftKey, additive: false });
				return;
			}
			if (row === undefined && from !== null) {
				const rowOfSong = await rowInList(from);
				if (rowOfSong === undefined || input !== inputCount) return;
				if (rowOfSong === -1) from = null;
				row = rowOfSong === -1 ? 0 : rowOfSong + step;
			}
			if (row === undefined || !(row >= 0 && row < total)) return;
			await loadRow(row);
			if (input !== inputCount || pages.failed) return;
		}
	}

	function handleListKeydown(event: KeyboardEvent) {
		const step = arrowStep(event);
		if (step === 0 || dragging) return;
		const focusedRow = (event.target as Element).closest('li');
		const focusedItem = pages.itemAt(Number(focusedRow?.dataset.index));
		if (focusedItem) startMove(event, focusedItem.entryId, step);
	}

	const isInList = (target: EventTarget | null) =>
		target instanceof Node && listElement !== undefined && listElement.contains(target);

	/**
	 * The keys for the selection, the arrows and Ctrl+Z work wherever the focus is while this is the
	 * window in focus: a press on a plain part of it, such as the title bar, leaves nothing in it with
	 * the focus. A song that has the focus takes its own arrow keys. A text field keeps its keys, and
	 * nothing gets through an open menu or dialog, or while songs are dragged.
	 */
	function handleWindowKeydown(event: KeyboardEvent) {
		// Escape closes the menu before it gets here, so the menu it came from counts too.
		const isInFieldOrMenu =
			event.target instanceof Element && event.target.closest('input, textarea, [role="menu"]');
		const isMenuOrDialogOpen =
			document.querySelector('[role="menu"], [aria-modal="true"]') !== null;
		if (!inFocus || isInFieldOrMenu || isMenuOrDialogOpen) return;
		if (dragging) {
			if (KEYS_PAUSED_BY_DRAG.includes(event.key)) event.preventDefault();
			return;
		}
		const hasCommandKey = event.ctrlKey || event.metaKey;
		const letter = event.key.toLowerCase();
		const step = arrowStep(event);
		if (hasCommandKey && letter === 'a') {
			event.preventDefault();
			void selectAll();
		} else if (hasCommandKey && letter === 'z' && !event.shiftKey && !event.altKey) {
			if (!canUndoSort) return;
			event.preventDefault();
			void undoSort();
		} else if (event.key === 'Escape') {
			selection.clear();
		} else if (event.altKey && (event.key === 'ArrowDown' || event.key === 'ArrowUp')) {
			event.preventDefault();
			void moveSelectionByOne(event.key === 'ArrowDown' ? 1 : -1);
		} else if (step !== 0 && !isInList(event.target)) {
			startMove(event, lastSongId, step);
		}
	}

	/** A right click where there is no row asks for the menu of the list. */
	function handleListContextmenu(event: MouseEvent) {
		if (event.defaultPrevented) return;
		event.preventDefault();
		openMenu({ x: event.clientX, y: event.clientY }, false, document.activeElement);
	}

	function openMenu(at: Position, ofRow: boolean, opener: Element | null) {
		menuOpener = opener;
		menu = { at, ofRow };
	}

	function openRowMenu(index: number, item: LibraryItem, at: Position) {
		lastSongId = item.entryId;
		if (!selection.has(item.entryId)) selection.only(item.entryId);
		openMenu(at, true, listElement?.querySelector(`li[data-index="${index}"] button`) ?? null);
	}

	function toggleMenu(event: MouseEvent) {
		if (menuWasOpenAtPress) {
			menuWasOpenAtPress = false;
			return;
		}
		const button = event.currentTarget as HTMLElement;
		const { left, bottom } = button.getBoundingClientRect();
		openMenu({ x: left, y: bottom }, false, button);
	}

	function giveBackFocus() {
		if (menuOpener?.isConnected && menuOpener instanceof HTMLElement) menuOpener.focus();
	}

	async function sort(field: SortField, direction: SortDirection) {
		messages = [];
		await host.sort(field, direction).catch((err) => {
			say([changeErrorText(err, m.library_sort_failed())], true);
		});
	}

	async function undoSort() {
		messages = [];
		await host.undoSort().catch((err) => {
			say([changeErrorText(err, m.library_undo_failed())], true);
		});
	}

	function askToRemove() {
		removing = selection.ids;
	}

	function cancelRemoving() {
		removing = undefined;
		giveBackFocus();
	}

	async function confirmRemoving() {
		const entryIds = removing;
		removing = undefined;
		if (!entryIds) return;
		messages = [];
		try {
			await host.remove(entryIds);
			selection.clear();
		} catch (err) {
			say([changeErrorText(err, m.library_remove_failed())], true);
		}
		giveBackFocus();
	}

	async function moveSelected(entryIds: number[], line: number): Promise<boolean> {
		messages = [];
		try {
			await host.move(entryIds, line);
			return true;
		} catch (err) {
			say([changeErrorText(err, m.library_move_failed())], true);
			return false;
		}
	}

	/** The rows of the selected entries from the top down, from the pages when they hold them all, else from the host. */
	async function rowsOfSelection(): Promise<SelectedRow[] | undefined> {
		const entryIds = selection.ids;
		if (entryIds.length <= PAGE_SIZE) {
			const rows = entryIds.flatMap((entryId) => {
				const index = pages.indexOf(entryId);
				return index === undefined ? [] : [{ index, entryId }];
			});
			if (rows.length === entryIds.length) return rows.sort((a, b) => a.index - b.index);
		}
		const everyEntry = await entryIdsBetween(0, total - 1);
		const wanted = new Set(entryIds);
		return everyEntry?.flatMap((entryId, index) =>
			wanted.has(entryId) ? [{ index, entryId }] : []
		);
	}

	/** The rows that sit next to each other, as one group each. */
	function groupsOf(rows: SelectedRow[]): SelectedRow[][] {
		const groups: SelectedRow[][] = [];
		for (const row of rows) {
			const group = groups[groups.length - 1];
			if (group && group[group.length - 1].index === row.index - 1) group.push(row);
			else groups.push([row]);
		}
		return groups;
	}

	function revealRow(index: number) {
		if (!listElement) return;
		const top = index * ROW_HEIGHT;
		const bottom = top + ROW_HEIGHT;
		if (top < listElement.scrollTop) scrollTop = listElement.scrollTop = top;
		else if (bottom > listElement.scrollTop + listHeight) {
			scrollTop = listElement.scrollTop = bottom - listHeight;
		}
	}

	/** Scrolls to the row if it is out of view, and gives it the focus. */
	async function focusRow(index: number) {
		revealRow(index);
		await tick();
		listElement?.querySelector<HTMLElement>(`li[data-index="${index}"] button`)?.focus();
	}

	/** Scrolls to the row so its page is asked for, and waits for it. */
	async function loadRow(index: number): Promise<LibraryItem | undefined> {
		revealRow(index);
		await tick();
		await pages.settled();
		return pages.itemAt(index);
	}

	/** Where the host has the song in the whole list: -1 when it is not in it, `undefined` when the host could not say. */
	async function rowInList(entryId: number): Promise<number | undefined> {
		return (await entryIdsBetween(0, total - 1))?.indexOf(entryId);
	}

	/** The list as the host has it right now. */
	async function currentEntryIds(): Promise<number[] | undefined> {
		try {
			return await host.entryIds('', 0, EVERY_ENTRY);
		} catch (err) {
			console.warn('cannot read the list', err);
			say([changeErrorText(err, m.library_move_failed())], true);
			return undefined;
		}
	}

	/**
	 * Where the entries are in `current`, if they are still next to each other and the song they would
	 * pass is not selected too. If not, they stay where they are, so the selected songs keep their order.
	 */
	function spanToMove(
		entryIds: number[],
		current: number[],
		selected: Set<number>,
		step: 1 | -1
	): { first: number; last: number } | undefined {
		const first = current.indexOf(entryIds[0]);
		const isTogether =
			first >= 0 && entryIds.every((entryId, offset) => current[first + offset] === entryId);
		if (!isTogether) return undefined;
		const last = first + entryIds.length - 1;
		const passed = current[step === -1 ? first - 1 : last + 1];
		return passed === undefined || selected.has(passed) ? undefined : { first, last };
	}

	/**
	 * Alt+Up or Down moves every selected song one place, so the gaps between them stay. Songs that
	 * sit next to each other move together, and the songs against the top or bottom stay where they are.
	 * The list may change between two moves, so each block after the first is looked up again.
	 */
	async function moveSelectionByOne(step: 1 | -1) {
		if (hasSearchText || selection.size === 0 || isMovingWithKeys) return;
		isMovingWithKeys = true;
		try {
			const version = selection.version;
			const rows = await rowsOfSelection();
			if (!rows || selection.version !== version) return;
			const selected = new Set(rows.map((row) => row.entryId));
			const groups = groupsOf(rows).filter((group) =>
				step === -1 ? group[0].index > 0 : group[group.length - 1].index < total - 1
			);
			const moved: { first: number; last: number }[] = [];
			for (const [turn, group] of groups.entries()) {
				const entryIds = group.map((row) => row.entryId);
				let span: { first: number; last: number } | undefined = {
					first: group[0].index,
					last: group[group.length - 1].index
				};
				if (turn > 0) {
					const current = await currentEntryIds();
					if (!current) return;
					span = spanToMove(entryIds, current, selected, step);
				}
				if (!span) continue;
				if (!(await moveSelected(entryIds, step === -1 ? span.first - 1 : span.last + 2))) return;
				moved.push(span);
			}
			if (moved.length === 0) return;
			const movedTo = step === -1 ? moved[0].first - 1 : moved[moved.length - 1].last + 1;
			revealRow(movedTo);
			await tick();
			listElement?.querySelector<HTMLElement>(`li[data-index="${movedTo}"] button`)?.focus();
		} finally {
			isMovingWithKeys = false;
		}
	}

	function noteInput() {
		inputCount++;
	}

	/** The click that follows the end of a drag is not meant for a row. */
	function endDrag() {
		dragging = undefined;
		ignoreClick = true;
		setTimeout(() => (ignoreClick = false), 0);
	}

	/** Whether the rows, which are all in the pages that are there, would stay where they are. */
	function staysInPlace(entryIds: number[], line: number) {
		if (entryIds.length > PAGE_SIZE) return false;
		const indexes = entryIds
			.map((entryId) => pages.indexOf(entryId))
			.filter((index) => index !== undefined);
		if (indexes.length !== entryIds.length) return false;
		return isNoMove(
			indexes.sort((a, b) => a - b),
			line
		);
	}

	const rowDrag: RowDragHandlers = {
		begin(origin) {
			if (hasSearchText || !listElement) return false;
			const index = Math.floor(
				(origin.y - listElement.getBoundingClientRect().top + listElement.scrollTop) / ROW_HEIGHT
			);
			const item = pages.itemAt(index);
			if (!item) return false;
			lastSongId = item.entryId;
			if (!selection.has(item.entryId)) selection.only(item.entryId);
			dragging = { at: origin, entryIds: selection.ids };
			return true;
		},
		move(at) {
			if (dragging) dragging = { ...dragging, at };
		},
		drop(at) {
			if (!dragging) return;
			const spot = targetAt(at);
			const { entryIds } = dragging;
			endDrag();
			if (spot?.kind !== 'line' || staysInPlace(entryIds, spot.line)) return;
			void moveSelected(entryIds, spot.line);
		},
		cancel: endDrag
	};
</script>

<svelte:window
	onkeydown={handleWindowKeydown}
	onkeydowncapture={noteInput}
	onpointerdowncapture={noteInput}
	onclickcapture={noteInput}
	oncontextmenucapture={noteInput}
/>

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
		<IconButton
			icon={faEllipsisVertical}
			title={m.library_menu()}
			size="sm"
			onpointerdown={() => (menuWasOpenAtPress = menu !== undefined)}
			onclick={toggleMenu}
		/>
	</div>

	<div
		bind:this={listElement}
		data-library-list
		class={[
			'relative min-h-0 flex-1 overflow-y-auto rounded',
			target?.kind === 'outline' && !dragging && 'ring-2 ring-secondary-500',
			dragging && 'cursor-grabbing select-none'
		]}
		onscroll={(event) => (scrollTop = event.currentTarget.scrollTop)}
		{@attach observeHeight}
		{@attach dragRows(rowDrag)}
		{@attach (element) => on(element, 'keydown', handleListKeydown)}
		{@attach (element) => on(element, 'contextmenu', handleListContextmenu)}
	>
		<ul aria-label={m.library_songs()} class="relative" style:height="{contentHeight}px">
			{#each rows as index (index)}
				{@const item = pages.itemAt(index)}
				<!-- h-11 is ROW_HEIGHT -->
				<li
					class="absolute inset-x-0 h-11 [&>button]:h-full"
					style:top="{index * ROW_HEIGHT}px"
					data-index={index}
					aria-setsize={total}
					aria-posinset={index + 1}
				>
					{#if item}
						{@const dimmed =
							item.missing || (dragging !== undefined && selection.has(item.entryId))}
						<SongRow
							title={item.missing ? missingTitle(item) : item.path}
							selected={selection.has(item.entryId)}
							{inFocus}
							onactivate={() => load(item)}
							onselect={(event) => clickRow(event, index, item)}
							onmenu={(at) => openRowMenu(index, item, at)}
						>
							<span class={['flex min-w-0 flex-1 flex-col', dimmed && 'opacity-50']}>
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
										dimmed && 'opacity-50'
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

	<Messages
		persistent={problems}
		notices={messages}
		onexpire={(expired) => (messages = messages.filter((notice) => notice.id !== expired.id))}
		ondismiss={() => (messages = [])}
	/>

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
		<div class="flex h-6 w-16 shrink-0 items-center justify-end">
			{#if canUndoSort}
				<button
					type="button"
					title={m.library_undo_title()}
					class="h-6 rounded border border-primary-700 bg-primary-800 px-2 text-xs text-primary-100 hover:bg-primary-700 focus-visible:ring-2 focus-visible:ring-secondary-400 focus-visible:outline-none"
					onclick={undoSort}
				>
					{m.library_undo()}
				</button>
			{/if}
		</div>
	</div>

	{#if menu}
		<ContextMenu
			items={menuItems}
			label={m.library_menu()}
			x={menu.at.x}
			y={menu.at.y}
			onClose={() => (menu = undefined)}
		/>
	{/if}

	{#if removing}
		<Modal title={m.library_remove()} onClose={cancelRemoving} width="22rem">
			<p class="text-primary-100">
				{m.library_remove_question({
					count: removing.length,
					total: numbers.format(removing.length)
				})}
			</p>
			<p class="text-primary-300">{m.library_remove_note()}</p>
			{#snippet actions()}
				<button
					type="button"
					class="rounded border border-primary-700 bg-primary-800 px-3 py-1.5 text-primary-100 hover:bg-primary-700 focus:border-secondary-500 focus:outline-none"
					onclick={cancelRemoving}
					{@attach (button) => button.focus()}
				>
					{m.library_cancel()}
				</button>
				<button
					type="button"
					class="rounded border border-danger-500 bg-danger-700 px-3 py-1.5 text-primary-50 hover:bg-danger-600 focus:border-secondary-500 focus:outline-none"
					onclick={confirmRemoving}
				>
					{m.library_remove()}
				</button>
			{/snippet}
		</Modal>
	{/if}
</div>
