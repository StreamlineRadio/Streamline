<script lang="ts">
	import { faChevronDown, faChevronRight, faPlus } from '@fortawesome/free-solid-svg-icons';
	import { FontAwesomeIcon } from '@fortawesome/svelte-fontawesome';
	import { tick } from 'svelte';
	import { on } from 'svelte/events';
	import type { SvelteSet } from 'svelte/reactivity';
	import { ancestorIds, listFolders, type FolderLine, type FolderNode } from './folder-tree';
	import { m } from './paraglide/messages.js';
	import { dragRows, type RowDragHandlers } from './reorder-drag';
	import { ALL_MEDIA, type Position } from './types';

	interface Props {
		folders: FolderNode[];
		openFolderId: string;
		/** The folder that lights up, because what is dragged would land in it. */
		highlightId: string | null;
		/**
		 * The line between two rows that a folder dragged now, in the tree or from the file manager, would
		 * land at. It is drawn over the edge of a row, so nothing moves while it shows.
		 */
		line: FolderLine | null;
		/** A folder dragged now, in the tree or from the file manager, would go to the top level. */
		outlined: boolean;
		/** The folders whose subfolders show. */
		expanded: SvelteSet<string>;
		/** Moves folders by dragging them in the tree. */
		folderDrag: RowDragHandlers;
		onopen: (folderId: string) => void;
		/** A right click on a folder, on All media, or for `null` on the empty part of the tree. */
		onmenu: (folderId: string | null, at: Position, opener: HTMLElement) => void;
		onnewfolder: () => void;
	}

	const {
		folders,
		openFolderId,
		highlightId,
		line,
		outlined,
		expanded,
		folderDrag,
		onopen,
		onmenu,
		onnewfolder
	}: Props = $props();

	/** One step in, per level of the tree. */
	const INDENT = 12;
	/** How far the focus ring sticks out of a row, in pixels. */
	const FOCUS_RING = 2;

	let tree = $state<HTMLElement>();

	const listed = $derived(listFolders(folders));
	const hasChildren = $derived(new Set(listed.flatMap((folder) => folder.parentId ?? [])));
	const shown = $derived(
		listed.filter((folder) => ancestorIds(folders, folder.id).every((id) => expanded.has(id)))
	);

	/** The open folder the tree unfolded to last, so a change in the library keeps what the user folded. */
	let unfoldedFor: string | undefined;

	// A folder that opens shows, also when it opens from elsewhere than the tree, or before the
	// folders are there.
	$effect(() => {
		if (openFolderId === unfoldedFor || !listed.some((folder) => folder.id === openFolderId)) {
			return;
		}
		unfoldedFor = openFolderId;
		for (const id of ancestorIds(folders, openFolderId)) expanded.add(id);
	});

	// The browser takes the focus from a row that goes or gets another place. This runs before the
	// rows change, and what comes after `tick` once they have.
	$effect.pre(() => {
		void shown;
		const row = document.activeElement?.closest<HTMLElement>('[data-folder-id]');
		if (!row || !tree?.contains(row)) return;
		const { folderId } = row.dataset;
		void tick().then(() => takeLostFocus(folderId));
	});

	/**
	 * Gives the focus to `folderId` when its row still shows, or else to the open folder, or to the
	 * nearest folder around that one that shows. Only when nothing has the focus.
	 */
	export function takeLostFocus(folderId?: string) {
		if (document.activeElement && document.activeElement !== document.body) return;
		const aroundOpen = ancestorIds(folders, openFolderId).reverse();
		const row = [folderId, openFolderId, ...aroundOpen]
			.map((id) => rows().find((candidate) => candidate.dataset.folderId === id))
			.find((candidate) => candidate !== undefined);
		if (row) focusRow(row);
	}

	const rows = () => [...(tree?.querySelectorAll<HTMLElement>('[data-folder-id]') ?? [])];

	function focusRow(row: HTMLElement) {
		reveal(row);
		row.querySelector<HTMLElement>('button:last-of-type')?.focus({ preventScroll: true });
	}

	/**
	 * Opens the folder in the row below or above `row` and moves the focus there, if there is such a
	 * row. The rows are the ones that show, so it skips folded subfolders and unfolds nothing.
	 */
	export function openBeside(row: HTMLElement, step: 1 | -1) {
		const shownRows = rows();
		const nextRow = shownRows[shownRows.indexOf(row) + step];
		if (nextRow) openRow(nextRow);
	}

	function openRow(row: HTMLElement) {
		onopen(row.dataset.folderId ?? ALL_MEDIA);
		focusRow(row);
	}

	/**
	 * Unfolds the folder in `row` when it has folded subfolders, and goes to its first subfolder when
	 * they show already. Does nothing for a folder without subfolders. The open folder stays the same
	 * when it unfolds.
	 */
	export function goIn(row: HTMLElement) {
		const { folderId } = row.dataset;
		if (!folderId || !hasChildren.has(folderId)) return;
		if (expanded.has(folderId)) openBeside(row, 1);
		else expanded.add(folderId);
	}

	/**
	 * Folds the folder in `row` when its subfolders show, and otherwise goes to the folder that holds
	 * it. Does nothing at the top level. The open folder stays the same when it folds.
	 */
	export function goOut(row: HTMLElement) {
		const { folderId } = row.dataset;
		if (!folderId) return;
		if (hasChildren.has(folderId) && expanded.delete(folderId)) return;
		const parentId = listed.find((folder) => folder.id === folderId)?.parentId;
		const parentRow = rows().find((candidate) => candidate.dataset.folderId === parentId);
		if (parentRow) openRow(parentRow);
	}

	/** Scrolls the tree just far enough to show the row. The browser would also scroll what is around the tree. */
	function reveal(row: HTMLElement) {
		if (!tree) return;
		const { top, bottom } = row.getBoundingClientRect();
		const view = tree.getBoundingClientRect();
		if (top - FOCUS_RING < view.top) tree.scrollTop -= view.top - top + FOCUS_RING;
		else if (bottom + FOCUS_RING > view.bottom) {
			tree.scrollTop += bottom - view.bottom + FOCUS_RING;
		}
	}

	/** WebKit on a Mac gives a clicked button no focus, and the arrow keys go on from the focus. */
	function focusClicked({ target }: MouseEvent) {
		if (!(target instanceof Element)) return;
		target.closest('button')?.focus({ preventScroll: true });
	}

	function toggle(folderId: string) {
		if (!expanded.delete(folderId)) expanded.add(folderId);
	}

	function openMenu(event: MouseEvent, folderId: string) {
		event.preventDefault();
		event.stopPropagation();
		onmenu(folderId, { x: event.clientX, y: event.clientY }, event.currentTarget as HTMLElement);
	}

	/** A right click that no row button took: on the rest of a row, or on the empty part of the tree. */
	function openTreeMenu(event: MouseEvent) {
		event.preventDefault();
		event.stopPropagation();
		const row = event.target instanceof Element ? event.target.closest('[data-folder-id]') : null;
		const opener = document.activeElement instanceof HTMLElement ? document.activeElement : tree;
		const folderId = row?.getAttribute('data-folder-id') ?? null;
		if (opener) onmenu(folderId, { x: event.clientX, y: event.clientY }, opener);
	}
</script>

<!-- The ::before covers the gaps left, right and below, so a drop there still counts as one in this column. -->
<nav
	aria-label={m.library_folders()}
	data-folder-column
	class="relative isolate flex min-h-0 w-2/5 max-w-48 shrink-0 flex-col gap-1 before:absolute before:-inset-x-1.5 before:top-0 before:-bottom-1.5 before:-z-10"
>
	<ul
		bind:this={tree}
		data-folder-tree
		class={[
			'min-h-0 flex-1 overflow-y-auto rounded bg-primary-900 p-0.5',
			outlined && 'ring-2 ring-secondary-500'
		]}
		{@attach dragRows(folderDrag, '[data-folder-row]')}
		{@attach (element) => on(element, 'click', focusClicked)}
		{@attach (element) => on(element, 'contextmenu', openTreeMenu)}
	>
		<li
			data-folder-id={ALL_MEDIA}
			data-highlighted={highlightId === ALL_MEDIA ? '' : undefined}
			class={[
				'flex h-7 items-center rounded pl-5',
				openFolderId === ALL_MEDIA && 'bg-primary-800',
				highlightId === ALL_MEDIA && 'bg-secondary-700/60 ring-2 ring-secondary-500 ring-inset'
			]}
		>
			<button
				type="button"
				class="h-full min-w-0 flex-1 truncate px-1 text-left text-xs font-medium text-primary-100 focus-visible:ring-2 focus-visible:ring-secondary-400 focus-visible:outline-none"
				aria-current={openFolderId === ALL_MEDIA ? 'true' : undefined}
				onclick={() => onopen(ALL_MEDIA)}
				oncontextmenu={(event) => openMenu(event, ALL_MEDIA)}
			>
				{m.library_all_media()}
			</button>
		</li>
		{#each shown as folder (folder.id)}
			{@const isOpen = folder.id === openFolderId}
			{@const isExpanded = expanded.has(folder.id)}
			<li
				data-folder-id={folder.id}
				data-highlighted={highlightId === folder.id ? '' : undefined}
				class={[
					'relative flex h-7 items-center rounded',
					isOpen && 'bg-primary-800',
					highlightId === folder.id && 'bg-secondary-700/60 ring-2 ring-secondary-500 ring-inset'
				]}
				style:padding-left="{folder.depth * INDENT}px"
			>
				{#if hasChildren.has(folder.id)}
					<button
						type="button"
						class="flex size-5 shrink-0 items-center justify-center rounded text-[0.6rem] text-primary-300 hover:text-primary-100 focus-visible:ring-2 focus-visible:ring-secondary-400 focus-visible:outline-none"
						aria-expanded={isExpanded}
						aria-label={isExpanded
							? m.library_hide_subfolders({ name: folder.name })
							: m.library_show_subfolders({ name: folder.name })}
						onclick={() => toggle(folder.id)}
					>
						<!-- svelte-fontawesome reads `icon` once, so a new icon needs a new component. -->
						{#key isExpanded}
							<FontAwesomeIcon icon={isExpanded ? faChevronDown : faChevronRight} />
						{/key}
					</button>
				{:else}
					<span class="size-5 shrink-0"></span>
				{/if}
				<button
					type="button"
					data-folder-row
					class="h-full min-w-0 flex-1 truncate px-1 text-left text-xs text-primary-100 focus-visible:ring-2 focus-visible:ring-secondary-400 focus-visible:outline-none"
					title={folder.path}
					aria-current={isOpen ? 'true' : undefined}
					onclick={() => onopen(folder.id)}
					oncontextmenu={(event) => openMenu(event, folder.id)}
				>
					{folder.name}
				</button>
				{#if line?.rowId === folder.id}
					<div
						data-folder-drop-line
						data-edge={line.edge}
						class={[
							'pointer-events-none absolute right-0 z-10 h-0.5 bg-secondary-500',
							line.edge === 'above' ? 'top-0' : 'bottom-0'
						]}
						style:left="{line.depth * INDENT}px"
					></div>
				{/if}
			</li>
		{/each}
	</ul>
	<button
		type="button"
		class="flex h-6 shrink-0 items-center gap-1.5 truncate rounded px-1.5 text-left text-xs text-primary-200 hover:bg-primary-800 focus-visible:ring-2 focus-visible:ring-secondary-400 focus-visible:outline-none"
		onclick={onnewfolder}
	>
		<FontAwesomeIcon icon={faPlus} />
		<span class="truncate">{m.library_new_folder()}</span>
	</button>
</nav>
