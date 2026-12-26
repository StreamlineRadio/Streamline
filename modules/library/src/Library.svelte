<script lang="ts">
	import { tick, untrack } from 'svelte';
	import { on } from 'svelte/events';
	import { SvelteMap, SvelteSet } from 'svelte/reactivity';
	import {
		faCircleExclamation,
		faEllipsisVertical,
		faFileCirclePlus,
		faFolderPlus
	} from '@fortawesome/free-solid-svg-icons';
	import { FontAwesomeIcon } from '@fortawesome/svelte-fontawesome';
	import {
		ContextMenu,
		IconButton,
		SongRow,
		type MenuItem,
		type ShowToast
	} from '@streamline/components';
	import { elementUnderToasts } from '@streamline/components/internal';
	import { edgeSpeed, isNoMove, keepTopRow, lineAt, rowHeightOf } from './drop-spot';
	import { formatDuration } from './duration';
	import {
		depthAt,
		isInside as isFolderInside,
		isSameSpot,
		lineAtRow,
		listFolders,
		rowZone,
		type FolderLine,
		type FolderNode
	} from './folder-tree';
	import FolderNameDialog from './FolderNameDialog.svelte';
	import FolderTree from './FolderTree.svelte';
	import { ImportTracker, type FinishedImport } from './import-tracker';
	import { ItemPages, PAGE_SIZE } from './item-pages.svelte';
	import type { FolderChange } from './library-state';
	import { m } from './paraglide/messages.js';
	import { getLocale } from './paraglide/runtime.js';
	import Question from './Question.svelte';
	import { dragRows, type RowDragHandlers } from './reorder-drag';
	import { Selection } from './selection.svelte';
	import {
		addSongDropTarget,
		songDropTargetAt,
		type Landing,
		type SongDropTarget
	} from './song-drop-targets';
	import {
		ALL_MEDIA,
		type CopyWhat,
		type DeleteItems,
		type DeleteOutcome,
		type AddRequest,
		type DragOver,
		type OutgoingSongs,
		type DropLine,
		type Dropped,
		type FolderChoice,
		type FolderClash,
		type ImportProgress,
		type LibraryHost,
		type LibraryItem,
		type Position,
		type SortDirection,
		type SortField
	} from './types';
	import { ViewChecks } from './view-checks';
	import {
		addErrorToasts,
		changeErrorToast,
		deleteFailureToasts,
		failure,
		folderErrorToast,
		freeName,
		information,
		loadErrorToast,
		locateErrorToasts,
		skippedToasts,
		success,
		unreadableToast,
		type Said
	} from './words';

	interface Props {
		/** Changes whenever the list may hold other items than before. */
		revision: number;
		/** The adds that run or wait. */
		imports: ImportProgress[];
		/** The list whose last sort can be undone, if there is one. */
		undoSortFolderId: string | null;
		/** The last change of the folders that can be undone. This and `undoSortFolderId` are never both set. */
		undoFolders: FolderChange | null;
		/** The folder tree without All media. `undefined` until the host has it. */
		folders: FolderNode[] | undefined;
		/** "Remove from this folder" asks first. */
		askBeforeRemoving: boolean;
		/** The folder the window opens on. One that is not there opens All media. */
		startFolderId: string;
		/** Where files from the file manager are while they are dragged over the app, if they are. */
		dragOver: DragOver | null;
		/**
		 * The user works in this window, also in its title bar, a menu or a dialog of it. The keys for
		 * the selection then work wherever the focus is, so a host with more windows has to say this.
		 */
		inFocus?: boolean;
		/** A row is one line, without the album, and 24 px high. Else it takes two lines and 44 px. */
		compact?: boolean;
		host: LibraryHost;
		/** Shows a message in the window, and answers with the function that closes it. */
		showToast: ShowToast;
	}

	const {
		revision,
		imports,
		undoSortFolderId,
		undoFolders,
		folders,
		askBeforeRemoving,
		startFolderId,
		dragOver,
		inFocus = true,
		compact = false,
		host,
		showToast
	}: Props = $props();

	/** Rows drawn above and below the ones in view, so a scroll shows no gaps before the rows fill in. */
	const OVERSCAN = 5;
	/** More entries than a list holds: the host answers with the ones there are. */
	const EVERY_ENTRY = 2 ** 32 - 1;
	/** How often a move looks again at the list after waiting for the host, as the list may change while it waits. */
	const MOVE_ATTEMPTS = 3;
	/** The keys that go through the folder tree: up and down by folder, right and left in and out. */
	const FOLDER_ARROWS = ['ArrowDown', 'ArrowUp', 'ArrowRight', 'ArrowLeft'];
	/** The keys that scroll the list, go through the folder tree or press a row, which do nothing while songs are dragged. */
	const KEYS_PAUSED_BY_DRAG = [...FOLDER_ARROWS, 'PageUp', 'PageDown', 'Home', 'End', ' '];

	/** The fields "Sort all" sorts by, in the order of the menu, that every list has. */
	const SORT_FIELDS: { field: SortField; label: () => string }[] = [
		{ field: 'title', label: () => m.library_sort_title() },
		{ field: 'artist', label: () => m.library_sort_artist() },
		{ field: 'album', label: () => m.library_sort_album() },
		{ field: 'length', label: () => m.library_sort_length() },
		{ field: 'fileName', label: () => m.library_sort_file_name() }
	];
	/** In All media both dates are one, so it has one "Date added". A folder has both. */
	const ALL_MEDIA_DATES: typeof SORT_FIELDS = [
		{ field: 'dateAddedToLibrary', label: () => m.library_sort_date_added() }
	];
	const FOLDER_DATES: typeof SORT_FIELDS = [
		{ field: 'dateAddedToList', label: () => m.library_sort_date_added_to_list() },
		{ field: 'dateAddedToLibrary', label: () => m.library_sort_date_added_to_library() }
	];
	/** What "Copy" copies, in the order of its menu. */
	const COPY_CHOICES: { what: CopyWhat; label: () => string }[] = [
		{ what: 'title', label: () => m.library_copy_title() },
		{ what: 'artist', label: () => m.library_copy_artist() },
		{ what: 'artistAndTitle', label: () => m.library_copy_artist_title() },
		{ what: 'fileLocation', label: () => m.library_copy_file_location() }
	];
	/** A selected song and the row it is in. */
	type SelectedRow = { index: number; entryId: number };
	/** A press of Alt+Up or Down, with the list and the songs selected at the press. */
	type KeyMove = { folderId: string; selected: Set<number>; step: 1 | -1; version: number };

	/**
	 * Where what is dragged now would land: at a line of a list, at the bottom of a list (the list
	 * gets an outline), at the bottom of a folder in the tree (the folder lights up), or on the
	 * empty part of the tree column, "New folder" included. There, folders become top-level folders
	 * (the tree gets an outline) and loose files go to All media (which lights up). On the edge of a
	 * folder in the tree, folders become folders at that line of the tree, and loose files go to All
	 * media as well.
	 */
	type Target =
		| { kind: 'line'; folderId: string; line: number; beforeEntryId: number | null }
		| { kind: 'outline'; folderId: string }
		| { kind: 'folder'; folderId: string }
		| { kind: 'topLevel'; folderId: typeof ALL_MEDIA }
		| { kind: 'between'; folderId: typeof ALL_MEDIA; line: FolderLine };

	/** Where the folder dragged in the tree would go: into a folder, or to a line between two. */
	type FolderDrop = { kind: 'into'; parentId: string | null } | { kind: 'line'; line: FolderLine };

	/** A question in a dialog, with the buttons that answer it. */
	type Asking = {
		title: string;
		text: string;
		note?: string;
		checkedNote?: string;
		checkboxLabel?: string;
		answers: { label: string; destructive?: boolean; onselect: (checked: boolean) => void }[];
		oncancel: () => void;
	};

	/** The dialog that names a new folder or renames one. */
	type NameDialog = {
		parentId: string | null;
		/** The folder that is renamed. A new folder has none. */
		folderId?: string;
		name: string;
		error: { text: string; newName?: string } | null;
	};

	const pages = new ItemPages((text, offset) => host.page(shownFolderId, text, offset));
	const tracker = new ImportTracker(showFinished, showUnreadable);
	const selection = new Selection();
	const viewChecks = new ViewChecks((songIds) => host.checkFiles(songIds));
	const numbers = new Intl.NumberFormat(getLocale());

	let searchText = $state('');
	/** The folder the user opened last. */
	let chosenFolderId = $state(untrack(() => startFolderId));
	/** What the search looks through while a folder is open. */
	let searchScope = $state<'list' | 'library'>('list');
	/** The folders whose subfolders show in the tree. */
	const expanded = new SvelteSet<string>();
	let asking = $state<Asking>();
	let nameDialog = $state<NameDialog>();
	let isPicking = $state(false);
	let root = $state<HTMLElement>();
	let listElement = $state<HTMLElement>();
	let folderTree = $state<FolderTree>();
	let scrollTop = $state(0);
	let listHeight = $state(0);
	let shownRevision = untrack(() => revision);
	/**
	 * Where the menu is, and whether it is the one of a row, which can also remove. A row whose file
	 * is missing gives its entry, for "Locate file". A row without an artist says so, since "Copy" has
	 * nothing to give for its artist.
	 */
	let menu = $state<{
		at: Position;
		ofRow: boolean;
		missingEntryId?: number;
		hasNoArtist?: boolean;
	}>();
	/** What had the focus when the menu opened, which gets it back when the menu is done. */
	let menuOpener: Element | null = null;
	/** The menu was open when the pointer went down on its button, which closed it. */
	let menuWasOpenAtPress = false;
	interface SongsDragged {
		at: Position;
		entryIds: number[];
		fromFolderId: string;
		/** The songs a search found can only go to other modules: no Library window takes them. */
		isFromSearch: boolean;
	}
	/** The songs that are dragged from this window, as selected when the drag started, from which list, and where the pointer is. */
	let dragging = $state.raw<SongsDragged>();
	/** The same songs, for the windows that are not of the Library. */
	let outgoing: OutgoingSongs | undefined;
	/** Songs dragged from another Library window over this one. */
	let draggedIn = $state<{ at: Position; fromFolderId: string }>();
	/** The other Library window the songs dragged from this one are over. */
	let hoveredWindow: SongDropTarget | undefined;
	/** The folder that is dragged in the tree, and where the pointer is. */
	let folderDragging = $state<{ folderId: string; at: Position }>();
	/** The menu of a folder in the tree, of All media there, or of the empty part for `null`. */
	let folderMenu = $state<{ at: Position; folderId: string | null }>();
	/** The click that ends a drag is not a click on a row. */
	let ignoreClick = false;
	/** A move with the keys runs or waits. A key held down must not add to them. */
	let isMovingWithKeys = false;
	/** The presses of Alt+Up and Down that wait for the move before them. */
	let waitingKeyMoves: KeyMove[] = [];
	/** The song the user last clicked or moved the focus to, which the arrow keys go on from when no song has the focus. */
	let lastSongId: number | null = null;
	/**
	 * Counts what the user does in the window. A move or a selection that waits for the host was meant
	 * for the list as it was, so it gives up when this has changed, also when the selection did not.
	 */
	let inputCount = 0;

	const listed = $derived(listFolders(folders ?? []));
	/** A folder that went, such as one that was deleted, leaves All media open. */
	const openFolderId = $derived(
		folders === undefined || listed.some((folder) => folder.id === chosenFolderId)
			? chosenFolderId
			: ALL_MEDIA
	);
	const openFolder = $derived(listed.find((folder) => folder.id === openFolderId));
	const total = $derived(pages.total ?? 0);
	const hasSearchText = $derived(searchText.trim() !== '');
	/** The list the rows are of: the open one, or All media for a search of the whole library. */
	const shownFolderId = $derived(
		hasSearchText && searchScope === 'library' ? ALL_MEDIA : openFolderId
	);
	const canUndoSort = $derived(undoSortFolderId !== null && undoSortFolderId === shownFolderId);
	/** One button and Ctrl+Z undo the last sort or move of folders, or else the last sort of this list. */
	const canUndo = $derived(canUndoSort || undoFolders !== null);
	const undoTitle = $derived.by(() => {
		if (undoFolders === 'move') return m.library_undo_folder_move_title();
		return undoFolders === 'sort' ? m.library_undo_folders_title() : m.library_undo_title();
	});
	/** The one height every place that works with rows reads: the rows in view, the line and the drag. */
	const rowHeight = $derived(rowHeightOf(compact));
	const firstRow = $derived(Math.max(0, Math.floor(scrollTop / rowHeight) - OVERSCAN));
	const lastRowInView = $derived(Math.ceil((scrollTop + listHeight) / rowHeight) + OVERSCAN);
	const rows = $derived(
		Array.from(
			{ length: Math.max(0, Math.min(lastRowInView, total - 1) - firstRow + 1) },
			(_, i) => firstRow + i
		)
	);
	const songIdsInView = $derived(
		rows.flatMap((index) => {
			const item = pages.itemAt(index);
			return item ? [item.songId] : [];
		})
	);
	/** At least as tall as the list, so the line at the bottom of a short list is in it. */
	const contentHeight = $derived(Math.max(total * rowHeight, listHeight));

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
	/** How to close the toast of each problem that shows now. */
	const closeProblems = new SvelteMap<string, () => void>();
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
		const sortFields = [
			...SORT_FIELDS,
			...(shownFolderId === ALL_MEDIA ? ALL_MEDIA_DATES : FOLDER_DATES)
		];
		const listItems: MenuItem[] = [
			{ label: m.library_select_all(), disabled: total === 0, onselect: selectAll },
			{
				label: m.library_sort_all(),
				disabled: total === 0 || hasSearchText,
				items: [
					...sortFields.map(({ field, label }) => ({
						label: label(),
						items: [
							{ label: m.library_sort_ascending(), onselect: () => sort(field, 'ascending') },
							{ label: m.library_sort_descending(), onselect: () => sort(field, 'descending') }
						]
					})),
					{ label: m.library_sort_shuffle(), onselect: shuffle }
				]
			}
		];
		if (!menu?.ofRow) return listItems;
		const missingEntryId = menu.missingEntryId;
		const hasNoArtist = menu.hasNoArtist && selection.size === 1;
		const inFolder = shownFolderId !== ALL_MEDIA;
		const folderTargets = (add: boolean): MenuItem => {
			const targets = listed.filter((folder) => add || folder.id !== shownFolderId);
			return {
				label: add ? m.library_add_to_folder() : m.library_move_to_folder(),
				disabled: targets.length === 0,
				items:
					targets.length === 0
						? undefined
						: targets.map((folder) => ({
								label: folder.path,
								onselect: () => sendSelected(folder.id, add)
							}))
			};
		};
		return [
			...(missingEntryId === undefined
				? []
				: [
						{
							label: m.library_locate(),
							disabled: isPicking,
							onselect: () => locate(missingEntryId)
						}
					]),
			{
				label: m.library_copy(),
				items: COPY_CHOICES.map(({ what, label }) => ({
					label: label(),
					disabled: what === 'artist' && hasNoArtist,
					onselect: () => copy(what)
				}))
			},
			...(inFolder ? [folderTargets(false)] : []),
			folderTargets(true),
			...(inFolder
				? [{ label: m.library_remove_from_folder(), onselect: askToRemoveFromFolder }]
				: []),
			{ label: m.library_remove(), destructive: true, onselect: askToRemoveFromLibrary },
			{
				label: m.library_delete_from_device(),
				destructive: true,
				disabled: missingEntryId !== undefined && selection.size === 1,
				onselect: askToDeleteFromDevice
			},
			{ ...listItems[0], separator: true },
			...listItems.slice(1)
		];
	});

	const folderMenuItems = $derived.by<MenuItem[]>(() => {
		const folderId = folderMenu?.folderId;
		const folder = listed.find((candidate) => candidate.id === folderId);
		const newFolder: MenuItem = {
			label: m.library_new_folder(),
			onselect: () => askForNewFolder(folder?.id ?? null)
		};
		const sortable = (parentId: string | null) =>
			listed.filter((candidate) => candidate.parentId === parentId).length > 1;
		if (!folder) {
			return [
				newFolder,
				{
					label: m.library_sort_folders(),
					disabled: !sortable(null),
					onselect: () => sortFolders(null)
				}
			];
		}
		const parents = [
			...(folder.parentId === null ? [] : [{ id: null, label: m.library_top_level() }]),
			...listed
				.filter(
					(candidate) =>
						candidate.id !== folder.parentId &&
						!isFolderInside(folders ?? [], candidate.id, folder.id)
				)
				.map((candidate) => ({ id: candidate.id, label: candidate.path }))
		];
		return [
			newFolder,
			{ label: m.library_rename(), onselect: () => askForNewName(folder.id) },
			{
				label: m.library_move_folder_to(),
				disabled: parents.length === 0,
				items:
					parents.length === 0
						? undefined
						: parents.map((parent) => ({
								label: parent.label,
								onselect: () => moveFolder(folder.id, parent.id)
							}))
			},
			{
				label: m.library_sort_subfolders(),
				disabled: !sortable(folder.id),
				onselect: () => sortFolders(folder.id)
			},
			{
				label: m.library_delete(),
				destructive: true,
				separator: true,
				onselect: () => askToDeleteFolder(folder.id)
			}
		];
	});

	/** Where the files from the file manager or the songs of a list are dragged now, if they are. */
	const pointer = $derived(
		dragging?.isFromSearch ? null : (dragging?.at ?? draggedIn?.at ?? dragOver)
	);
	/** The list the dragged songs are from. `undefined` for files from the file manager. */
	const songsFrom = $derived(dragging?.fromFolderId ?? draggedIn?.fromFolderId);
	const target = $derived.by<Target | null>(() => {
		void scrollTop;
		return pointer ? targetAt(pointer, songsFrom) : null;
	});
	/** Where the folder dragged in the tree would go: into a folder, or to the top level for `null`. */
	const folderTarget = $derived(
		folderDragging ? folderTargetAt(folderDragging.at, folderDragging.folderId) : undefined
	);
	/** Over the empty part of the tree or an edge of a folder, loose files would go to All media. */
	const isOverTreeGap = $derived(target?.kind === 'topLevel' || target?.kind === 'between');
	const highlightedFolderId = $derived.by(() => {
		if (folderTarget) return folderTarget.kind === 'into' ? folderTarget.parentId : null;
		if (isOverTreeGap) return dragOver?.dragged?.files ? ALL_MEDIA : null;
		return target?.kind === 'folder' ? target.folderId : null;
	});
	const isTopLevelTarget = $derived(
		folderTarget
			? folderTarget.kind === 'into' && folderTarget.parentId === null
			: target?.kind === 'topLevel' && dragOver?.dragged?.folders === true
	);
	/** The line between two folders that what is dragged would land at, if it would. */
	const folderLine = $derived.by(() => {
		if (folderTarget) return folderTarget.kind === 'line' ? folderTarget.line : null;
		return target?.kind === 'between' && dragOver?.dragged?.folders === true ? target.line : null;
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

	// The library of the host store also changes for the progress of an add, and a prop of it tells
	// so even when its value is the same. Only a real change of the revision lists again.
	$effect(() => {
		if (revision === shownRevision) return;
		shownRevision = revision;
		untrack(() => pages.refresh());
	});

	// Another list shows, such as another folder: its rows are not those of the list before.
	let listedFolderId = untrack(() => shownFolderId);
	$effect(() => {
		const folderId = shownFolderId;
		if (folderId === listedFolderId) return;
		listedFolderId = folderId;
		untrack(() => {
			selection.clear();
			pages.reopen();
			if (listElement) listElement.scrollTop = 0;
			scrollTop = 0;
		});
	});

	// The row at the top of the list stays there when the rows change height. The rows in view are
	// worked out from the new scroll at once, so no page far from them is asked for meanwhile, and
	// the list scrolls there when it has its new size.
	let shownRowHeight = untrack(() => rowHeight);
	$effect.pre(() => {
		const height = rowHeight;
		if (height === shownRowHeight) return;
		const previousHeight = shownRowHeight;
		shownRowHeight = height;
		untrack(() => {
			scrollTop = keepTopRow(scrollTop, previousHeight, height);
			void tick().then(() => {
				if (listElement) listElement.scrollTop = scrollTop;
			});
		});
	});

	$effect(() => viewChecks.show(songIdsInView));
	$effect(() => () => viewChecks.stop());
	$effect(() => () => (waitingKeyMoves = []));

	$effect(() => host.onImports((current) => tracker.update(current)));
	$effect(() => host.onDrop(handleDrop));

	// A problem that lasts shows once, as a toast that stays, and the toast goes when its cause does.
	// The window takes care of the icon that holds it when the user folds it. Two adds that run into
	// the same problem say the same text, so they share one toast.
	$effect(() => {
		const current = new Set<string>(problems);
		untrack(() => {
			for (const text of current) {
				if (!closeProblems.has(text)) {
					closeProblems.set(text, showToast({ kind: 'error', text, lasting: true }));
				}
			}
			for (const [text, close] of closeProblems) {
				if (current.has(text)) continue;
				close();
				closeProblems.delete(text);
			}
		});
	});
	$effect(() => () => {
		for (const close of closeProblems.values()) close();
		closeProblems.clear();
	});

	const asDropTarget: SongDropTarget = {
		holds: (element) => root?.contains(element) ?? false,
		hover(at, fromFolderId) {
			draggedIn = at ? { at, fromFolderId } : undefined;
			return at ? landingOf(targetAt(at, fromFolderId)) : null;
		}
	};
	$effect(() => addSongDropTarget(asDropTarget));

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
		listedFolderId = shownFolderId;
		selection.clear();
		pages.search(searchText);
		if (listElement) listElement.scrollTop = 0;
		scrollTop = 0;
	}

	function openFolderAt(folderId: string) {
		if (folderId === openFolderId) return;
		chosenFolderId = folderId;
		host.saveOpenFolder(folderId);
	}

	const isInside = (position: Position, rect: DOMRect) =>
		position.x >= rect.left &&
		position.x < rect.right &&
		position.y >= rect.top &&
		position.y < rect.bottom;

	/**
	 * What dropping at `position` does, or `null` when nothing lands there or it is not over this
	 * window. `songsFrom` is the list of dragged songs, and `undefined` for files from the file manager.
	 * Songs are in All media already, so they never land there from a folder.
	 */
	function targetAt(position: Position, songsFrom: string | undefined): Target | null {
		const under = elementUnderToasts(position.x, position.y);
		if (!root || !listElement || !under || !root.contains(under)) return null;
		const treeRow = under.closest<HTMLElement>('[data-folder-tree] [data-folder-id]');
		if (treeRow) {
			const folderId = treeRow.dataset.folderId ?? ALL_MEDIA;
			const isRefused =
				songsFrom !== undefined && (folderId === ALL_MEDIA || folderId === songsFrom);
			if (isRefused) return null;
			const line = songsFrom === undefined ? lineUnder(treeRow, position) : undefined;
			return line ? { kind: 'between', folderId: ALL_MEDIA, line } : { kind: 'folder', folderId };
		}
		if (songsFrom === undefined && under.closest('[data-folder-column]')) {
			return { kind: 'topLevel', folderId: ALL_MEDIA };
		}
		if (songsFrom !== undefined && songsFrom !== ALL_MEDIA && openFolderId === ALL_MEDIA) {
			return null;
		}
		const rect = listElement.getBoundingClientRect();
		const isOverList = isInside(position, rect);
		if (songsFrom !== undefined && !isOverList) return null;
		if (hasSearchText || !isOverList) return { kind: 'outline', folderId: openFolderId };
		const line = lineAt(position.y, rect.top, listElement.scrollTop, total, rowHeight);
		const itemBelow = line < total ? pages.itemAt(line) : undefined;
		if (line < total && !itemBelow) return { kind: 'outline', folderId: openFolderId };
		return {
			kind: 'line',
			folderId: openFolderId,
			line,
			beforeEntryId: itemBelow?.entryId ?? null
		};
	}

	/** The line between rows that the pointer is at on the row of the tree, or `undefined` in the middle of it. */
	function lineUnder(treeRow: HTMLElement, { x, y }: Position) {
		const { folderId } = treeRow.dataset;
		if (!folderId || folderId === ALL_MEDIA) return undefined;
		const { left, top, height } = treeRow.getBoundingClientRect();
		const zone = rowZone(y, top, height);
		if (zone === 'inside') return undefined;
		return lineAtRow(folders ?? [], folderId, zone, expanded, depthAt(x - left));
	}

	function landingOf(spot: Target | null): Landing | null {
		if (!spot) return null;
		return { folderId: spot.folderId, line: spot.kind === 'line' ? spot.line : null };
	}

	/**
	 * Where the folder would go if it were let go at `position`, or nothing when it can't go there:
	 * onto a line between two folders, into the folder under the pointer, or to the top level from
	 * the empty part of the tree, where it goes below the last folder. A folder that is where it
	 * would land stays out of it.
	 */
	function folderTargetAt(position: Position, folderId: string): FolderDrop | undefined {
		const column = root?.querySelector('[data-folder-column]');
		const under = elementUnderToasts(position.x, position.y);
		if (!column || !under || !column.contains(under)) return undefined;
		const treeRow = under.closest<HTMLElement>('[data-folder-id]');
		const parentId = treeRow?.dataset.folderId ?? null;
		const folder = listed.find((candidate) => candidate.id === folderId);
		if (parentId === ALL_MEDIA) return undefined;
		const line = treeRow ? lineUnder(treeRow, position) : undefined;
		if (line) {
			const isInsideItself =
				line.parentId !== null && isFolderInside(folders ?? [], line.parentId, folderId);
			return isInsideItself || isSameSpot(folders ?? [], line, folderId)
				? undefined
				: { kind: 'line', line };
		}
		if (parentId !== null && isFolderInside(folders ?? [], parentId, folderId)) return undefined;
		const isLastAtTopLevel =
			listed.filter((candidate) => candidate.parentId === null).at(-1)?.id === folderId;
		if (parentId === null ? isLastAtTopLevel : folder?.parentId === parentId) return undefined;
		return { kind: 'into', parentId };
	}

	/** Shows each message as a toast of its own, which closes by itself or with its X. */
	function say(toasts: Said[]) {
		for (const toast of toasts) showToast(toast);
	}

	function handleDrop({ paths, x, y }: Dropped) {
		const spot = targetAt({ x, y }, undefined);
		if (!spot || paths.length === 0) return;
		const asFolders =
			spot.kind === 'topLevel' ||
			spot.kind === 'between' ||
			(spot.kind === 'folder' && spot.folderId !== ALL_MEDIA);
		void add(
			paths,
			spot.kind === 'between' ? (spot.line.parentId ?? ALL_MEDIA) : spot.folderId,
			spot.kind === 'line' ? spot.beforeEntryId : null,
			asFolders,
			spot.kind === 'between' ? spot.line : undefined
		);
	}

	async function pickAndAdd(pick: () => Promise<string[]>) {
		isPicking = true;
		let paths: string[] = [];
		try {
			paths = await pick();
		} catch (err) {
			console.warn('cannot pick files', err);
			say([failure(m.library_pick_failed())]);
		} finally {
			isPicking = false;
		}
		if (paths.length > 0) await add(paths, openFolderId, null);
	}

	/** Shows the question, and answers with the value of the button and the checkbox, or `null` for "Cancel". */
	function ask<Value>(
		question: Omit<Asking, 'answers' | 'oncancel'> & {
			answers: { label: string; destructive?: boolean; value: Value }[];
		}
	): Promise<{ value: Value; checked: boolean } | null> {
		return new Promise((resolve) => {
			const answer = (given: { value: Value; checked: boolean } | null) => {
				asking = undefined;
				resolve(given);
			};
			asking = {
				...question,
				answers: question.answers.map(({ label, destructive, value }) => ({
					label,
					destructive,
					onselect: (checked) => answer({ value, checked })
				})),
				oncancel: () => answer(null)
			};
		});
	}

	/** "Merge", or the free numbered name. `others` is how many clashes wait after this one. */
	const askAboutClash = (clash: Omit<FolderClash, 'path'>, mergeNote: string, others = 0) =>
		ask<'merge' | 'number'>({
			title: m.library_name_taken_title(),
			text: clash.canMerge
				? m.library_name_taken({ name: clash.name })
				: m.library_name_of_all_media(),
			note: clash.canMerge ? mergeNote : undefined,
			checkboxLabel: others > 0 ? m.library_for_the_others() : undefined,
			answers: [
				...(clash.canMerge ? [{ label: m.library_merge(), value: 'merge' as const }] : []),
				{ label: m.library_use_name({ name: clash.newName }), value: 'number' as const }
			]
		});

	/** The answer for each clash, one by one, or `null` when the user cancels. */
	async function chooseForClashes(clashes: FolderClash[]) {
		const choices: { path: string; choice: FolderChoice }[] = [];
		let forTheRest: 'merge' | 'number' | undefined;
		for (const [index, clash] of clashes.entries()) {
			let chosen = forTheRest;
			if (!chosen) {
				const others = clashes.length - index - 1;
				const answer = await askAboutClash(clash, m.library_merge_note(), others);
				if (!answer) return null;
				chosen = answer.value;
				if (answer.checked) forTheRest = chosen;
			}
			choices.push({
				path: clash.path,
				choice:
					chosen === 'merge' && clash.canMerge
						? { kind: 'merge' }
						: { kind: 'name', name: clash.newName }
			});
		}
		return choices;
	}

	/**
	 * Adds the paths to the list, at the line above the entry or at the bottom. Folders ask first
	 * whether their subfolders become folders, and then about each name that is taken. The spot
	 * belongs to the entry, so it holds while the questions are open. With `asFolders` each folder
	 * becomes a folder in the list whatever the answer, so it only asks when there are subfolders.
	 * With a `line` of the tree, the folders become folders there, in the list `folderId` that the
	 * line is in, and the loose files go to All media.
	 */
	async function add(
		paths: string[],
		folderId: string,
		beforeEntryId: number | null,
		asFolders = false,
		line?: FolderLine
	) {
		let check;
		try {
			check = await host.checkAdd(folderId, paths);
		} catch (err) {
			say(addErrorToasts(err));
			return;
		}
		let keepSubfolders = false;
		if (asFolders ? check.hasSubfolders : check.folders.length > 0) {
			const folderCount = check.folders.length;
			const count = { count: folderCount, total: numbers.format(folderCount) };
			const list = listed.find((folder) => folder.id === folderId)?.name ?? m.library_all_media();
			let text = m.library_add_folders_question({ ...count, list });
			if (asFolders) {
				text =
					folderId === ALL_MEDIA
						? m.library_add_folders_top_level_question(count)
						: m.library_add_folders_into_question({ ...count, folder: list });
			}
			const answer = await ask({
				title: m.library_add_folders_title(count),
				text,
				note: asFolders ? m.library_keep_subfolders_note() : undefined,
				checkboxLabel: m.library_keep_subfolders(),
				answers: [{ label: m.library_add(), value: 'add' }]
			});
			if (!answer) return;
			keepSubfolders = answer.checked;
		}
		const choices = asFolders || keepSubfolders ? await chooseForClashes(check.clashes) : [];
		if (!choices) return;
		const splitsLooseFiles = line !== undefined && folderId !== ALL_MEDIA;
		const folderPaths = splitsLooseFiles ? check.folders : paths;
		const looseFiles = splitsLooseFiles ? check.files : [];
		if (splitsLooseFiles) say(skippedToasts(check.skipped));
		if (folderPaths.length > 0) {
			await addTo({
				paths: folderPaths,
				folderId,
				beforeEntryId,
				keepSubfolders,
				asFolders,
				folderLine: line ? { beforeFolderId: line.beforeId } : null,
				choices
			});
		}
		if (looseFiles.length > 0) {
			await addTo({
				paths: looseFiles,
				folderId: ALL_MEDIA,
				beforeEntryId: null,
				keepSubfolders: false,
				asFolders: false,
				folderLine: null,
				choices: []
			});
		}
	}

	function addTo(request: AddRequest) {
		return host
			.add(request)
			.then((skipped) => say(skippedToasts(skipped)))
			.catch((err) => say(addErrorToasts(err)));
	}

	function stop(importId: number) {
		tracker.stopped(importId);
		host.stopImport(importId).catch((err) => {
			tracker.notStopped(importId);
			say(addErrorToasts(err));
		});
	}

	function showUnreadable(folders: string[]) {
		say([unreadableToast(folders)]);
	}

	function showFinished({ total: added, alreadyThere }: FinishedImport) {
		if (added === 0) {
			say([information(m.library_nothing_found())]);
		} else if (alreadyThere > 0 && added !== null) {
			const wording =
				alreadyThere === added ? m.library_all_already_there : m.library_already_there;
			say([information(wording({ count: alreadyThere, total: numbers.format(added) }))]);
		}
	}

	async function load(item: LibraryItem) {
		await host.loadSong(item.songId).catch((err) => {
			say([loadErrorToast(err, item.title)]);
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
			return await host.entryIds(shownFolderId, searchText, first, last - first + 1);
		} catch (err) {
			console.warn('cannot select the songs', err);
			say([changeErrorToast(err, m.library_select_failed())]);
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

	/**
	 * Goes one row up or down in the folder tree from the row that has the focus. Right unfolds the
	 * folder or goes in to its first subfolder, and Left folds it or goes out to the folder that holds
	 * it. With Shift, Ctrl, Cmd or Alt it does nothing. WebKit would scroll the tree for those, past
	 * the row that has the focus, so they are stopped too.
	 */
	function handleFolderArrow(event: KeyboardEvent) {
		if (!FOLDER_ARROWS.includes(event.key)) return;
		const row = (event.target as Element).closest<HTMLElement>('[data-folder-id]');
		if (!row) return;
		event.preventDefault();
		if (event.shiftKey || event.ctrlKey || event.metaKey || event.altKey) return;
		if (event.key === 'ArrowRight') folderTree?.goIn(row);
		else if (event.key === 'ArrowLeft') folderTree?.goOut(row);
		else folderTree?.openBeside(row, event.key === 'ArrowDown' ? 1 : -1);
	}

	const isInList = (target: EventTarget | null) =>
		target instanceof Node && listElement !== undefined && listElement.contains(target);

	/**
	 * The keys for the selection, the arrows and Ctrl+Z work wherever the focus is while this is the
	 * window in focus: a press on a plain part of it, such as the title bar, leaves nothing in it with
	 * the focus. A song that has the focus takes its own arrow keys. In the folder tree they go through
	 * the folders and never through the songs. A text field and the "Search in" list keep their keys,
	 * and nothing gets through an open menu or dialog, or while songs or a folder are dragged.
	 */
	function handleWindowKeydown(event: KeyboardEvent) {
		// Escape closes the menu before it gets here, so the menu it came from counts too.
		const isInFieldOrMenu =
			event.target instanceof Element &&
			event.target.closest('input, textarea, select, [role="menu"]');
		const isInFolders = event.target instanceof Element && event.target.closest('nav') !== null;
		const isMenuOrDialogOpen =
			document.querySelector('[role="menu"], [aria-modal="true"]') !== null;
		if (!inFocus || isInFieldOrMenu || isMenuOrDialogOpen) return;
		const hasCommandKey = event.ctrlKey || event.metaKey;
		const letter = event.key.toLowerCase();
		if (dragging || folderDragging) {
			if (KEYS_PAUSED_BY_DRAG.includes(event.key) || (hasCommandKey && letter === 'a')) {
				event.preventDefault();
			}
			return;
		}
		const step = arrowStep(event);
		if (hasCommandKey && letter === 'a') {
			event.preventDefault();
			void selectAll();
		} else if (hasCommandKey && letter === 'z' && !event.shiftKey && !event.altKey) {
			if (!canUndo) return;
			event.preventDefault();
			void undo();
		} else if (event.key === 'Escape') {
			selection.clear();
		} else if (isInFolders) {
			handleFolderArrow(event);
		} else if (event.altKey && (event.key === 'ArrowDown' || event.key === 'ArrowUp')) {
			event.preventDefault();
			pressToMoveByOne(event.key === 'ArrowDown' ? 1 : -1, event.repeat);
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

	function openMenu(at: Position, ofRow: boolean, opener: Element | null, item?: LibraryItem) {
		menuOpener = opener;
		menu = {
			at,
			ofRow,
			missingEntryId: item?.missing ? item.entryId : undefined,
			hasNoArtist: item !== undefined && !item.artist?.trim()
		};
	}

	function openRowMenu(index: number, item: LibraryItem, at: Position) {
		lastSongId = item.entryId;
		if (!selection.has(item.entryId)) selection.only(item.entryId);
		openMenu(
			at,
			true,
			listElement?.querySelector(`li[data-index="${index}"] button`) ?? null,
			item
		);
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

	/** Gives the focus back to where a menu was opened, once what the user chose in it is done. */
	async function giveBackFocus() {
		// The window is not in focus until the dialog that has just closed is gone.
		await tick();
		const hasMovedOn = !inFocus || document.activeElement?.closest('[role="menu"]');
		if (hasMovedOn || !(menuOpener instanceof HTMLElement)) return;
		if (menuOpener.isConnected) menuOpener.focus();
		else if (menuOpener.matches('[data-folder-row]')) folderTree?.takeLostFocus();
	}

	async function sort(field: SortField, direction: SortDirection) {
		dropWaitingKeyMoves(shownFolderId);
		await host.sort(shownFolderId, field, direction).catch((err) => {
			say([changeErrorToast(err, m.library_sort_failed())]);
		});
	}

	/** "Copy": the text of every selected song, also of the songs whose page is not loaded. */
	async function copy(what: CopyWhat) {
		await host.copy(shownFolderId, selection.ids, what).catch((err) => {
			say([changeErrorToast(err, m.library_copy_failed())]);
		});
	}

	async function shuffle() {
		dropWaitingKeyMoves(shownFolderId);
		await host.shuffle(shownFolderId).catch((err) => {
			say([changeErrorToast(err, m.library_shuffle_failed())]);
		});
	}

	/** "Undo": of the last sort or move of folders, or else of the last sort of the list that shows. */
	async function undo() {
		const change = undoFolders;
		if (change === null) {
			dropWaitingKeyMoves(shownFolderId);
			await host.undoSort(shownFolderId).catch((err) => {
				say([changeErrorToast(err, m.library_undo_failed())]);
			});
			return;
		}
		const fallback =
			change === 'move' ? m.library_undo_folder_move_failed() : m.library_undo_failed();
		try {
			const missing = await host.undoFolders();
			if (!missing) return;
			const { folderName: name, count } = missing;
			say([
				information(m.library_folder_back_without({ name, count, total: numbers.format(count) }))
			]);
		} catch (err) {
			say([folderErrorToast(err, fallback)]);
		}
	}

	/** Sorts the folders directly in the folder, or at the top level for `null`. */
	async function sortFolders(parentId: string | null) {
		await host.sortFolders(parentId).catch((err) => {
			say([folderErrorToast(err, m.library_sort_folders_failed())]);
		});
		giveBackFocus();
	}

	/** Takes the selected songs out of the library, in a folder as well as in All media. */
	async function askToRemoveFromLibrary() {
		const folderId = shownFolderId;
		const entryIds = selection.ids;
		const count = entryIds.length;
		const answer = await ask({
			title: m.library_remove(),
			text: m.library_remove_question({ count, total: numbers.format(count) }),
			note: m.library_remove_note(),
			answers: [{ label: m.library_remove(), destructive: true, value: true }]
		});
		if (answer) {
			try {
				await (folderId === ALL_MEDIA
					? host.remove(ALL_MEDIA, entryIds)
					: host.removeFromLibrary(folderId, entryIds));
				selection.clear();
			} catch (err) {
				say([changeErrorToast(err, m.library_remove_failed())]);
			}
		}
		giveBackFocus();
	}

	/**
	 * "Locate file": the user picks the file of the song of the entry. Other missing songs that moved
	 * along with it are fixed too.
	 */
	async function locate(entryId: number) {
		const folderId = shownFolderId;
		isPicking = true;
		let paths: string[] = [];
		try {
			paths = await host.pickFile();
		} catch (err) {
			console.warn('cannot pick a file', err);
			say([failure(m.library_pick_failed())]);
		} finally {
			isPicking = false;
		}
		if (paths.length > 0) {
			try {
				const fixed = await host.locate(folderId, entryId, paths[0]);
				say([
					fixed === 0
						? information(m.library_located_none())
						: success(m.library_located({ count: fixed, total: numbers.format(fixed) }))
				]);
			} catch (err) {
				say(locateErrorToasts(err));
			}
		}
		giveBackFocus();
	}

	/** "Delete from device": asks first, with "Delete permanently" off, then deletes the files of the selected songs. */
	async function askToDeleteFromDevice() {
		const items: DeleteItems = {
			kind: 'entries',
			folderId: shownFolderId,
			entryIds: selection.ids
		};
		const count = items.entryIds.length;
		const answer = await ask({
			title: m.library_delete_from_device(),
			text: m.library_delete_question({ count, total: numbers.format(count) }),
			note: m.library_delete_note(),
			checkedNote: m.library_delete_permanently_note(),
			checkboxLabel: m.library_delete_permanently(),
			answers: [{ label: m.library_delete(), destructive: true, value: true }]
		});
		if (answer) {
			await deleteFiles(items, answer.checked);
		}
		giveBackFocus();
	}

	/**
	 * Deletes the files and says what happened to them. The files on a drive without a trash can
	 * only go for good, so that is asked once more, before anything is said: the messages would show
	 * behind that question.
	 */
	async function deleteFiles(items: DeleteItems, permanently: boolean) {
		let outcome: DeleteOutcome;
		try {
			outcome = await host.deleteFromDevice(items, permanently);
		} catch (err) {
			say([changeErrorToast(err, m.library_delete_failed())]);
			return;
		}
		const { deleted } = outcome;
		if (deleted > 0) selection.clear();
		const noTrash = outcome.failed.filter((failed) => failed.reason === 'noTrash');
		const answer =
			noTrash.length === 0
				? null
				: await ask({
						title: m.library_no_trash_title(),
						text: m.library_no_trash_question({
							count: noTrash.length,
							total: numbers.format(noTrash.length)
						}),
						note: m.library_no_trash_note(),
						answers: [{ label: m.library_delete_permanently(), destructive: true, value: true }]
					});
		if (deleted > 0) {
			const wording = permanently ? m.library_deleted_permanently : m.library_deleted_to_trash;
			say([success(wording({ count: deleted, total: numbers.format(deleted) }))]);
		}
		if (outcome.removalFailed) say([failure(m.library_delete_not_removed())]);
		say(deleteFailureToasts(outcome.failed.filter((failed) => failed.reason !== 'noTrash')));
		if (noTrash.length === 0) return;
		if (answer) {
			await deleteFiles({ kind: 'songs', songIds: noTrash.map((failed) => failed.songId) }, true);
		} else {
			say(deleteFailureToasts(noTrash));
		}
	}

	/** Takes the selected songs out of the open folder. They stay in the library. */
	async function askToRemoveFromFolder() {
		const folderId = shownFolderId;
		const entryIds = selection.ids;
		const count = entryIds.length;
		if (askBeforeRemoving) {
			const answer = await ask({
				title: m.library_remove_from_folder(),
				text: m.library_remove_from_folder_question({
					count,
					total: numbers.format(count),
					folder: openFolder?.name ?? ''
				}),
				note: m.library_remove_from_folder_note(),
				checkboxLabel: m.library_dont_ask_again(),
				answers: [{ label: m.library_remove_from_folder(), destructive: true, value: true }]
			});
			if (!answer) {
				giveBackFocus();
				return;
			}
			if (answer.checked) {
				host.stopAskingBeforeRemoving().catch((err) => {
					console.warn('cannot save "Don\'t ask again"', err);
					say([failure(m.library_dont_ask_failed())]);
				});
			}
		}
		try {
			await host.remove(folderId, entryIds);
			selection.clear();
		} catch (err) {
			say([changeErrorToast(err, m.library_remove_from_folder_failed())]);
		}
		giveBackFocus();
	}

	/** Moves the songs of the entries to a spot in another list, or adds them there. */
	async function transfer(
		fromFolderId: string,
		entryIds: number[],
		toFolderId: string,
		line: number | null,
		add: boolean
	) {
		try {
			if (add) {
				await host.addTo(fromFolderId, entryIds, toFolderId, line);
			} else {
				await host.moveTo(fromFolderId, entryIds, toFolderId, line);
				if (fromFolderId !== ALL_MEDIA && fromFolderId === shownFolderId) selection.clear();
			}
		} catch (err) {
			const fallback = add ? m.library_add_to_failed() : m.library_move_failed();
			say([changeErrorToast(err, fallback)]);
		}
	}

	/** "Move to folder" or "Add to folder": the selected songs go to the bottom of the folder. */
	function sendSelected(folderId: string, add: boolean) {
		void transfer(shownFolderId, selection.ids, folderId, null, add);
	}

	function askForNewFolder(parentId: string | null) {
		nameDialog = { parentId, name: '', error: null };
	}

	function askForNewName(folderId: string) {
		const folder = listed.find((candidate) => candidate.id === folderId);
		if (folder)
			nameDialog = { parentId: folder.parentId, folderId, name: folder.name, error: null };
	}

	function closeNameDialog() {
		nameDialog = undefined;
		giveBackFocus();
	}

	async function submitName(name: string) {
		const dialog = nameDialog;
		if (!dialog) return;
		if (dialog.folderId === undefined) {
			await createFolder(dialog, name);
			return;
		}
		nameDialog = undefined;
		await renameFolder(dialog.folderId, name);
		giveBackFocus();
	}

	async function createFolder(dialog: NameDialog, name: string) {
		try {
			await host.createFolder(dialog.parentId, name);
			if (dialog.parentId !== null) expanded.add(dialog.parentId);
			closeNameDialog();
		} catch (err) {
			if (nameDialog !== dialog) return;
			const { text } = folderErrorToast(err, m.library_create_folder_failed());
			nameDialog = { ...dialog, error: { text, newName: freeName(err) } };
		}
	}

	/** The id of the folder that holds the songs after a rename or a move, or nothing when it didn't happen. */
	async function askOnClash(
		change: (onClash: 'refuse' | 'merge' | 'number') => Promise<string>,
		mergeNote: string,
		fallback: string
	): Promise<string | undefined> {
		try {
			return await change('refuse');
		} catch (err) {
			const newName = freeName(err);
			if (newName === undefined) {
				say([folderErrorToast(err, fallback)]);
				return undefined;
			}
			const { name, canMerge } = err as { name: string; canMerge: boolean };
			const answer = await askAboutClash({ name, newName, canMerge }, mergeNote);
			if (!answer) return undefined;
			try {
				return await change(answer.value);
			} catch (secondErr) {
				say([folderErrorToast(secondErr, fallback)]);
				return undefined;
			}
		}
	}

	/** A merged folder goes: a window that had it open opens the folder it merged into. */
	function followMerge(folderId: string, keptId: string | undefined) {
		if (keptId !== undefined && keptId !== folderId && chosenFolderId === folderId) {
			openFolderAt(keptId);
		}
	}

	async function renameFolder(folderId: string, name: string) {
		const keptId = await askOnClash(
			(onClash) => host.renameFolder(folderId, name, onClash),
			m.library_merge_note(),
			m.library_rename_folder_failed()
		);
		followMerge(folderId, keptId);
	}

	/** Moves the folder into `parentId` (the top level for `null`), to the line there or to the bottom. */
	async function moveFolder(
		folderId: string,
		parentId: string | null,
		line: DropLine | null = null
	) {
		const keptId = await askOnClash(
			(onClash) => host.moveFolder(folderId, parentId, line, onClash),
			m.library_merge_move_note(),
			m.library_move_folder_failed()
		);
		if (keptId !== undefined && parentId !== null) expanded.add(parentId);
		followMerge(folderId, keptId);
	}

	async function askToDeleteFolder(folderId: string) {
		const name = listed.find((folder) => folder.id === folderId)?.name ?? '';
		const answer = await ask({
			title: m.library_delete_folder(),
			text: m.library_delete_folder_question({ name }),
			note: m.library_delete_folder_note(),
			answers: [{ label: m.library_delete(), destructive: true, value: true }]
		});
		if (answer) {
			await host.deleteFolder(folderId).catch((err) => {
				say([folderErrorToast(err, m.library_delete_folder_failed())]);
			});
		}
		giveBackFocus();
	}

	function openFolderMenu(folderId: string | null, at: Position, opener: HTMLElement) {
		menuOpener = opener;
		folderMenu = { at, folderId };
	}

	async function moveSelected(
		folderId: string,
		entryIds: number[],
		line: number
	): Promise<boolean> {
		try {
			await host.move(folderId, entryIds, line);
			return true;
		} catch (err) {
			say([changeErrorToast(err, m.library_move_failed())]);
			return false;
		}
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
		const top = index * rowHeight;
		const bottom = top + rowHeight;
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
	async function currentEntryIds(folderId: string): Promise<number[] | undefined> {
		try {
			return await host.entryIds(folderId, '', 0, EVERY_ENTRY);
		} catch (err) {
			console.warn('cannot read the list', err);
			say([changeErrorToast(err, m.library_move_failed())]);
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
	 * Alt+Up or Down moves the selected songs one place. Every press counts: one that comes while songs
	 * move waits for its turn. A key held down does not, so it stops when it is let go. A move that fails
	 * drops the presses that wait, and so does closing the library.
	 */
	function pressToMoveByOne(step: 1 | -1, isHeldDown: boolean) {
		if (hasSearchText || selection.size === 0 || (isHeldDown && isMovingWithKeys)) return;
		waitingKeyMoves.push({
			folderId: shownFolderId,
			selected: new Set(selection.ids),
			step,
			version: selection.version
		});
		if (!isMovingWithKeys) void runKeyMoves();
	}

	/** A sort, a shuffle, an undo or a drop that orders a list was meant for the list as it is after the presses before it, so those presses give up. */
	function dropWaitingKeyMoves(folderId: string) {
		waitingKeyMoves = waitingKeyMoves.filter((waiting) => waiting.folderId !== folderId);
	}

	async function runKeyMoves() {
		isMovingWithKeys = true;
		try {
			for (let next = waitingKeyMoves.shift(); next; next = waitingKeyMoves.shift()) {
				if (!(await moveByOne(next))) return;
			}
		} finally {
			waitingKeyMoves = [];
			isMovingWithKeys = false;
		}
	}

	/**
	 * Moves every selected song one place, so the gaps between them stay. Songs that sit next to each
	 * other move together, and the songs against the top or bottom stay where they are. The host says
	 * where each block is: the list may change between two moves, and the rows on screen may still be
	 * from before the last one. False when a move failed, so the presses that wait are dropped.
	 */
	async function moveByOne({ folderId, selected, step, version }: KeyMove): Promise<boolean> {
		const everyEntry = await currentEntryIds(folderId);
		if (!everyEntry) return false;
		const rows = everyEntry.flatMap((entryId, index) =>
			selected.has(entryId) ? [{ index, entryId }] : []
		);
		const groups = groupsOf(rows).filter((group) =>
			step === -1 ? group[0].index > 0 : group[group.length - 1].index < everyEntry.length - 1
		);
		const moved: { first: number; last: number }[] = [];
		for (const [turn, group] of groups.entries()) {
			const entryIds = group.map((row) => row.entryId);
			let span: { first: number; last: number } | undefined = {
				first: group[0].index,
				last: group[group.length - 1].index
			};
			if (turn > 0) {
				const current = await currentEntryIds(folderId);
				if (!current) return false;
				span = spanToMove(entryIds, current, selected, step);
			}
			if (!span) continue;
			if (!(await moveSelected(folderId, entryIds, step === -1 ? span.first - 1 : span.last + 2))) {
				return false;
			}
			moved.push(span);
		}
		if (moved.length === 0 || selection.version !== version) return true;
		const movedTo = step === -1 ? moved[0].first - 1 : moved[moved.length - 1].last + 1;
		revealRow(movedTo);
		await tick();
		listElement?.querySelector<HTMLElement>(`li[data-index="${movedTo}"] button`)?.focus();
		return true;
	}

	function noteInput() {
		inputCount++;
	}

	/** The click that follows the end of a drag is not meant for a row. */
	function endDrag() {
		outgoing?.cancel();
		outgoing = undefined;
		dragging = undefined;
		folderDragging = undefined;
		hoveredWindow?.hover(null, '');
		hoveredWindow = undefined;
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

	/**
	 * Drops the songs where they land. In their own list they move to the line, also with Ctrl. In
	 * another list they move, or with Ctrl they are added.
	 */
	function dropSongs(fromFolderId: string, entryIds: number[], landing: Landing, add: boolean) {
		if (landing.folderId !== fromFolderId) {
			void transfer(fromFolderId, entryIds, landing.folderId, landing.line, add);
		} else if (landing.line !== null && !staysInPlace(entryIds, landing.line)) {
			dropWaitingKeyMoves(fromFolderId);
			void moveSelected(fromFolderId, entryIds, landing.line);
		}
	}

	const rowDrag: RowDragHandlers = {
		begin(origin) {
			if (!listElement) return false;
			const index = Math.floor(
				(origin.y - listElement.getBoundingClientRect().top + listElement.scrollTop) / rowHeight
			);
			const item = pages.itemAt(index);
			if (!item) return false;
			lastSongId = item.entryId;
			if (!selection.has(item.entryId)) selection.only(item.entryId);
			const [entryIds, fromFolderId] = [selection.ids, shownFolderId];
			dragging = { at: origin, entryIds, fromFolderId, isFromSearch: hasSearchText };
			outgoing = host.dragSongs(fromFolderId, entryIds);
			return true;
		},
		move(at, { shift, add }) {
			if (!dragging) return;
			outgoing?.move({ ...at, shift, copy: add });
			const { fromFolderId, isFromSearch } = dragging;
			dragging = { ...dragging, at };
			if (isFromSearch) return;
			const other = songDropTargetAt(at, asDropTarget);
			if (other !== hoveredWindow) hoveredWindow?.hover(null, fromFolderId);
			hoveredWindow = other;
			other?.hover(at, fromFolderId);
		},
		drop(at, { shift, add }) {
			if (!dragging) return;
			const { fromFolderId, entryIds, isFromSearch } = dragging;
			const landing = hoveredWindow
				? hoveredWindow.hover(at, fromFolderId)
				: landingOf(targetAt(at, fromFolderId));
			outgoing?.drop({ ...at, shift, copy: add }).catch((err) => {
				console.warn('cannot drop the songs', err);
				say([failure(m.library_drag_failed())]);
			});
			endDrag();
			if (landing && !isFromSearch) dropSongs(fromFolderId, entryIds, landing, add);
		},
		cancel: endDrag
	};

	const folderDrag: RowDragHandlers = {
		begin(origin) {
			const row = document
				.elementFromPoint(origin.x, origin.y)
				?.closest<HTMLElement>('[data-folder-id]');
			const folderId = row?.dataset.folderId;
			if (!folderId || folderId === ALL_MEDIA) return false;
			folderDragging = { folderId, at: origin };
			return true;
		},
		move(at) {
			if (folderDragging) folderDragging = { ...folderDragging, at };
		},
		drop(at) {
			const folderId = folderDragging?.folderId;
			const spot = folderId ? folderTargetAt(at, folderId) : undefined;
			endDrag();
			if (!folderId || !spot) return;
			if (spot.kind === 'into') {
				void moveFolder(folderId, spot.parentId);
				return;
			}
			const { parentId, beforeId } = spot.line;
			void moveFolder(folderId, parentId, { beforeFolderId: beforeId });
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
		<div class={['w-32 min-w-0 shrink', openFolderId === ALL_MEDIA && 'invisible']}>
			<select
				aria-label={m.library_search_in()}
				class="form-input truncate"
				bind:value={searchScope}
				disabled={openFolderId === ALL_MEDIA}
			>
				<option value="list">{m.library_this_list()}</option>
				<option value="library">{m.library_whole_library()}</option>
			</select>
		</div>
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

	<div class="flex min-h-0 flex-1 gap-1.5">
		<FolderTree
			bind:this={folderTree}
			folders={folders ?? []}
			{openFolderId}
			highlightId={highlightedFolderId}
			line={folderLine}
			outlined={isTopLevelTarget}
			{expanded}
			{folderDrag}
			onopen={(folderId) => {
				if (!ignoreClick) openFolderAt(folderId);
			}}
			onmenu={openFolderMenu}
			onnewfolder={() => {
				menuOpener = document.activeElement;
				askForNewFolder(null);
			}}
		/>
		<div
			bind:this={listElement}
			data-library-list
			class={[
				'relative min-h-0 min-w-0 flex-1 overflow-y-auto rounded',
				target?.kind === 'outline' && target.folderId !== songsFrom && 'ring-2 ring-secondary-500',
				(dragging || folderDragging) && 'cursor-grabbing select-none'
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
					<li
						class={['absolute inset-x-0 [&>button]:h-full', compact && '[&>button]:py-0']}
						style:top="{index * rowHeight}px"
						style:height="{rowHeight}px"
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
								<span
									class={[
										'flex min-w-0 flex-1',
										compact ? 'items-baseline gap-2' : 'flex-col',
										dimmed && 'opacity-50'
									]}
								>
									<span class="truncate text-sm">
										{item.title}
									</span>
									{#if compact}
										{#if item.artist}
											<span
												class="min-w-[min(3rem,35%)] shrink-2 truncate text-xs text-primary-300"
											>
												{item.artist}
											</span>
										{/if}
									{:else if item.artist || item.album}
										<span class="truncate text-xs text-primary-300">
											{[item.artist, item.album].filter(Boolean).join(' · ')}
										</span>
									{/if}
								</span>
								{#if item.missing}
									<span
										role="img"
										aria-label={m.library_missing()}
										title={m.library_missing()}
										class="shrink-0 text-danger-400"
									>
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
						style:top="{target.line * rowHeight}px"
					></div>
				{/if}
			</ul>
			{#if pages.total === 0}
				<div
					class="pointer-events-none absolute inset-0 flex flex-col items-center justify-center gap-1 p-2 text-center"
				>
					{#if hasSearchText}
						<p class="text-xs text-primary-300">{m.library_no_matches()}</p>
					{:else if shownFolderId !== ALL_MEDIA}
						<p class="text-sm font-medium text-primary-200">{m.library_folder_empty_title()}</p>
						<p class="text-xs text-primary-300">
							{imports.length > 0 ? m.library_empty_adding() : m.library_folder_empty_hint()}
						</p>
					{:else}
						<p class="text-sm font-medium text-primary-200">{m.library_empty_title()}</p>
						<p class="text-xs text-primary-300">
							{imports.length > 0 ? m.library_empty_adding() : m.library_empty_hint()}
						</p>
					{/if}
				</div>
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
		<div class="flex h-6 w-16 shrink-0 items-center justify-end">
			{#if canUndo}
				<button
					type="button"
					title={undoTitle}
					class="h-6 rounded border border-primary-700 bg-primary-800 px-2 text-xs text-primary-100 hover:bg-primary-700 focus-visible:ring-2 focus-visible:ring-secondary-400 focus-visible:outline-none"
					onclick={undo}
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

	{#if folderMenu}
		<ContextMenu
			items={folderMenuItems}
			label={m.library_folders()}
			x={folderMenu.at.x}
			y={folderMenu.at.y}
			onClose={() => (folderMenu = undefined)}
		/>
	{/if}

	{#if asking}
		{#key asking}
			<Question {...asking} />
		{/key}
	{/if}

	{#if nameDialog}
		<FolderNameDialog
			title={nameDialog.folderId === undefined
				? m.library_new_folder_title()
				: m.library_rename_folder()}
			name={nameDialog.name}
			submitLabel={nameDialog.folderId === undefined ? m.library_create() : m.library_rename()}
			error={nameDialog.error}
			onsubmit={submitName}
			onusenumbered={submitName}
			oncancel={closeNameDialog}
		/>
	{/if}
</div>
