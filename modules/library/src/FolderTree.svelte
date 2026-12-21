<script lang="ts">
	import { faChevronDown, faChevronRight, faPlus } from '@fortawesome/free-solid-svg-icons';
	import { FontAwesomeIcon } from '@fortawesome/svelte-fontawesome';
	import type { SvelteSet } from 'svelte/reactivity';
	import { ancestorIds, listFolders, type FolderNode } from './folder-tree';
	import { m } from './paraglide/messages.js';
	import { dragRows, type RowDragHandlers } from './reorder-drag';
	import { ALL_MEDIA, type Position } from './types';

	interface Props {
		folders: FolderNode[];
		openFolderId: string;
		/** The folder that lights up, because what is dragged would land in it. */
		highlightId: string | null;
		/** A folder dragged now would go to the top level. */
		outlined: boolean;
		/** The folders whose subfolders show. */
		expanded: SvelteSet<string>;
		/** Moves folders by dragging them in the tree. */
		folderDrag: RowDragHandlers;
		onopen: (folderId: string) => void;
		/** A right click on a folder, or on All media. */
		onmenu: (folderId: string, at: Position, opener: HTMLElement) => void;
		onnewfolder: () => void;
	}

	const {
		folders,
		openFolderId,
		highlightId,
		outlined,
		expanded,
		folderDrag,
		onopen,
		onmenu,
		onnewfolder
	}: Props = $props();

	/** One step in, per level of the tree. */
	const INDENT = 12;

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

	function toggle(folderId: string) {
		if (!expanded.delete(folderId)) expanded.add(folderId);
	}

	function openMenu(event: MouseEvent, folderId: string) {
		event.preventDefault();
		event.stopPropagation();
		onmenu(folderId, { x: event.clientX, y: event.clientY }, event.currentTarget as HTMLElement);
	}
</script>

<nav aria-label={m.library_folders()} class="flex min-h-0 w-2/5 max-w-48 shrink-0 flex-col gap-1">
	<ul
		data-folder-tree
		class={[
			'min-h-0 flex-1 overflow-y-auto rounded bg-primary-900 p-0.5',
			outlined && 'ring-2 ring-secondary-500'
		]}
		{@attach dragRows(folderDrag, '[data-folder-row]')}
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
					'flex h-7 items-center rounded',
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
