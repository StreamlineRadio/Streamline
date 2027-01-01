import { elementUnderToasts } from '@streamline/components/internal';
import { edgeSpeed, isNoMove, lineAt } from './drop-spot';
import type { FolderActions } from './folder-actions.svelte';
import {
	depthAt,
	isInside as isFolderInside,
	isSameSpot,
	lineAtRow,
	rowZone,
	type FolderLine,
	type FolderNode,
	type ListedFolder
} from './folder-tree';
import { PAGE_SIZE, type ItemPages } from './item-pages.svelte';
import type { KeyMoves } from './key-moves';
import { m } from './paraglide/messages.js';
import type { Questions } from './questions.svelte';
import type { RowDragHandlers } from './reorder-drag';
import type { Selection } from './selection.svelte';
import {
	addSongDropTarget,
	songDropTargetAt,
	type Landing,
	type SongDropTarget
} from './song-drop-targets';
import {
	ALL_MEDIA,
	type DragOver,
	type Dropped,
	type LibraryHost,
	type OutgoingSongs,
	type Position
} from './types';
import { failure, type Said } from './words';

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

interface SongsDragged {
	at: Position;
	entryIds: number[];
	fromFolderId: string;
	/** The songs of a narrowed list can only go to other modules: no Library window takes them. */
	isFromNarrowed: boolean;
}

/** What the drags use of the Library. */
interface DragsContext {
	readonly host: LibraryHost;
	readonly dragOver: DragOver | null;
	readonly root: HTMLElement | undefined;
	readonly listElement: HTMLElement | undefined;
	/** The scroll of the list, which a drag near its top or bottom edge changes. */
	scrollTop: number;
	readonly rowHeight: number;
	readonly total: number;
	/** A search, or only the songs that can't play, leaves songs out of the list. */
	readonly isNarrowed: boolean;
	readonly openFolderId: string;
	readonly shownFolderId: string;
	readonly folders: FolderNode[] | undefined;
	readonly listed: ListedFolder[];
	/** The folders whose subfolders show in the tree. */
	expanded: Set<string>;
	/** The song the arrow keys go on from. */
	lastSongId: number | null;
	pages: ItemPages;
	selection: Selection;
	questions: Pick<Questions, 'add'>;
	folderActions: Pick<FolderActions, 'moveFolder'>;
	keyMoves: Pick<KeyMoves, 'dropWaitingKeyMoves'>;
	transfer(
		fromFolderId: string,
		entryIds: number[],
		toFolderId: string,
		line: number | null,
		add: boolean
	): Promise<void>;
	moveSelected(folderId: string, entryIds: number[], line: number): Promise<void>;
	say(toasts: Said[]): void;
}

/** What is dragged in or over the Library, where it would land, and what a drop does. */
export function createDrags(library: DragsContext) {
	const {
		expanded,
		pages,
		selection,
		questions,
		folderActions,
		keyMoves,
		transfer,
		moveSelected,
		say
	} = library;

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
	/** The click that ends a drag is not a click on a row. */
	let ignoreClick = false;

	/** Where the files from the file manager or the songs of a list are dragged now, if they are. */
	const pointer = $derived(
		dragging?.isFromNarrowed ? null : (dragging?.at ?? draggedIn?.at ?? library.dragOver)
	);
	/** The list the dragged songs are from. `undefined` for files from the file manager. */
	const songsFrom = $derived(dragging?.fromFolderId ?? draggedIn?.fromFolderId);
	const target = $derived.by<Target | null>(() => {
		void library.scrollTop;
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
		if (isOverTreeGap) return library.dragOver?.dragged?.files ? ALL_MEDIA : null;
		return target?.kind === 'folder' ? target.folderId : null;
	});
	const isTopLevelTarget = $derived(
		folderTarget
			? folderTarget.kind === 'into' && folderTarget.parentId === null
			: target?.kind === 'topLevel' && library.dragOver?.dragged?.folders === true
	);
	/** The line between two folders that what is dragged would land at, if it would. */
	const folderLine = $derived.by(() => {
		if (folderTarget) return folderTarget.kind === 'line' ? folderTarget.line : null;
		return target?.kind === 'between' && library.dragOver?.dragged?.folders === true
			? target.line
			: null;
	});
	const scrollSpeed = $derived.by(() => {
		if (!pointer || !library.listElement || target === null) return 0;
		const rect = library.listElement.getBoundingClientRect();
		return isInside(pointer, rect) ? edgeSpeed(pointer.y, rect.top, rect.bottom) : 0;
	});

	$effect(() => library.host.onDrop(handleDrop));

	const asDropTarget: SongDropTarget = {
		holds: (element) => library.root?.contains(element) ?? false,
		hover(at, fromFolderId) {
			draggedIn = at ? { at, fromFolderId } : undefined;
			return at ? landingOf(targetAt(at, fromFolderId)) : null;
		}
	};
	$effect(() => addSongDropTarget(asDropTarget));

	$effect(() => {
		const element = library.listElement;
		if (scrollSpeed === 0 || !element) return;
		// The scroll event waits for the next frame, which can come several ticks late. The line
		// and the rows follow the list right away.
		const timer = setInterval(() => {
			element.scrollTop += scrollSpeed;
			library.scrollTop = element.scrollTop;
		}, 16);
		return () => clearInterval(timer);
	});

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
		if (!library.root || !library.listElement || !under || !library.root.contains(under))
			return null;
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
		if (songsFrom !== undefined && songsFrom !== ALL_MEDIA && library.openFolderId === ALL_MEDIA) {
			return null;
		}
		const rect = library.listElement.getBoundingClientRect();
		const isOverList = isInside(position, rect);
		if (songsFrom !== undefined && !isOverList) return null;
		if (library.isNarrowed || !isOverList)
			return { kind: 'outline', folderId: library.openFolderId };
		const line = lineAt(
			position.y,
			rect.top,
			library.listElement.scrollTop,
			library.total,
			library.rowHeight
		);
		const itemBelow = line < library.total ? pages.itemAt(line) : undefined;
		if (line < library.total && !itemBelow)
			return { kind: 'outline', folderId: library.openFolderId };
		return {
			kind: 'line',
			folderId: library.openFolderId,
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
		return lineAtRow(library.folders ?? [], folderId, zone, expanded, depthAt(x - left));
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
		const column = library.root?.querySelector('[data-folder-column]');
		const under = elementUnderToasts(position.x, position.y);
		if (!column || !under || !column.contains(under)) return undefined;
		const treeRow = under.closest<HTMLElement>('[data-folder-id]');
		const parentId = treeRow?.dataset.folderId ?? null;
		const folder = library.listed.find((candidate) => candidate.id === folderId);
		if (parentId === ALL_MEDIA) return undefined;
		const line = treeRow ? lineUnder(treeRow, position) : undefined;
		if (line) {
			const isInsideItself =
				line.parentId !== null && isFolderInside(library.folders ?? [], line.parentId, folderId);
			return isInsideItself || isSameSpot(library.folders ?? [], line, folderId)
				? undefined
				: { kind: 'line', line };
		}
		if (parentId !== null && isFolderInside(library.folders ?? [], parentId, folderId))
			return undefined;
		const isLastAtTopLevel =
			library.listed.filter((candidate) => candidate.parentId === null).at(-1)?.id === folderId;
		if (parentId === null ? isLastAtTopLevel : folder?.parentId === parentId) return undefined;
		return { kind: 'into', parentId };
	}

	function handleDrop({ paths, x, y }: Dropped) {
		const spot = targetAt({ x, y }, undefined);
		if (!spot || paths.length === 0) return;
		const asFolders =
			spot.kind === 'topLevel' ||
			spot.kind === 'between' ||
			(spot.kind === 'folder' && spot.folderId !== ALL_MEDIA);
		void questions.add(
			paths,
			spot.kind === 'between' ? (spot.line.parentId ?? ALL_MEDIA) : spot.folderId,
			spot.kind === 'line' ? spot.beforeEntryId : null,
			asFolders,
			spot.kind === 'between' ? spot.line : undefined
		);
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
			keyMoves.dropWaitingKeyMoves(fromFolderId);
			void moveSelected(fromFolderId, entryIds, landing.line);
		}
	}

	const rowDrag: RowDragHandlers = {
		begin(origin) {
			if (!library.listElement) return false;
			const index = Math.floor(
				(origin.y -
					library.listElement.getBoundingClientRect().top +
					library.listElement.scrollTop) /
					library.rowHeight
			);
			const item = pages.itemAt(index);
			if (!item) return false;
			library.lastSongId = item.entryId;
			if (!selection.has(item.entryId)) selection.only(item.entryId);
			const [entryIds, fromFolderId] = [selection.ids, library.shownFolderId];
			dragging = { at: origin, entryIds, fromFolderId, isFromNarrowed: library.isNarrowed };
			outgoing = library.host.dragSongs(fromFolderId, entryIds);
			return true;
		},
		move(at, { shift, add }) {
			if (!dragging) return;
			outgoing?.move({ ...at, shift, copy: add });
			const { fromFolderId, isFromNarrowed } = dragging;
			dragging = { ...dragging, at };
			if (isFromNarrowed) return;
			const other = songDropTargetAt(at, asDropTarget);
			if (other !== hoveredWindow) hoveredWindow?.hover(null, fromFolderId);
			hoveredWindow = other;
			other?.hover(at, fromFolderId);
		},
		drop(at, { shift, add }) {
			if (!dragging) return;
			const { fromFolderId, entryIds, isFromNarrowed } = dragging;
			const landing = hoveredWindow
				? hoveredWindow.hover(at, fromFolderId)
				: landingOf(targetAt(at, fromFolderId));
			outgoing?.drop({ ...at, shift, copy: add }).catch((err) => {
				console.warn('cannot drop the songs', err);
				say([failure(m.library_drag_failed())]);
			});
			endDrag();
			if (landing && !isFromNarrowed) dropSongs(fromFolderId, entryIds, landing, add);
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
				void folderActions.moveFolder(folderId, spot.parentId);
				return;
			}
			const { parentId, beforeId } = spot.line;
			void folderActions.moveFolder(folderId, parentId, { beforeFolderId: beforeId });
		},
		cancel: endDrag
	};

	return {
		get dragging() {
			return dragging;
		},
		get folderDragging() {
			return folderDragging;
		},
		get ignoreClick() {
			return ignoreClick;
		},
		get target() {
			return target;
		},
		get songsFrom() {
			return songsFrom;
		},
		get highlightedFolderId() {
			return highlightedFolderId;
		},
		get folderLine() {
			return folderLine;
		},
		get isTopLevelTarget() {
			return isTopLevelTarget;
		},
		rowDrag,
		folderDrag
	};
}
