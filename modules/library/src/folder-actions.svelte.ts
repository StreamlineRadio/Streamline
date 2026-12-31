import type { MenuItem } from '@streamline/components';
import { isInside as isFolderInside, type FolderNode, type ListedFolder } from './folder-tree';
import { m } from './paraglide/messages.js';
import type { Questions } from './questions.svelte';
import type { DropLine, LibraryHost } from './types';
import { folderErrorToast, freeName, type Said } from './words';

/** The dialog that names a new folder or renames one. */
type NameDialog = {
	parentId: string | null;
	/** The folder that is renamed. A new folder has none. */
	folderId?: string;
	name: string;
	error: { text: string; newName?: string } | null;
};

/** What the folder actions use of the Library. */
interface FolderActionsContext {
	readonly host: LibraryHost;
	/** The folder tree without All media. `undefined` until the host has it. */
	readonly folders: FolderNode[] | undefined;
	readonly listed: ListedFolder[];
	readonly chosenFolderId: string;
	/** The folders whose subfolders show in the tree. */
	expanded: Set<string>;
	questions: Pick<Questions, 'ask' | 'askAboutClash'>;
	openFolderAt(folderId: string): void;
	say(toasts: Said[]): void;
	giveBackFocus(): void;
}

/** What the user does with folders, and the dialog that names one. */
export function createFolderActions(library: FolderActionsContext) {
	const { expanded, questions, openFolderAt, say, giveBackFocus } = library;
	let nameDialog = $state<NameDialog>();

	/** The menu of a folder in the tree, of All media there, or of the empty part for `null`. */
	function menuItems(folderId: string | null | undefined): MenuItem[] {
		const folder = library.listed.find((candidate) => candidate.id === folderId);
		const newFolder: MenuItem = {
			label: m.library_new_folder(),
			onselect: () => askForNewFolder(folder?.id ?? null)
		};
		const sortable = (parentId: string | null) =>
			library.listed.filter((candidate) => candidate.parentId === parentId).length > 1;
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
			...library.listed
				.filter(
					(candidate) =>
						candidate.id !== folder.parentId &&
						!isFolderInside(library.folders ?? [], candidate.id, folder.id)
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
	}

	/** Sorts the folders directly in the folder, or at the top level for `null`. */
	async function sortFolders(parentId: string | null) {
		await library.host.sortFolders(parentId).catch((err) => {
			say([folderErrorToast(err, m.library_sort_folders_failed())]);
		});
		giveBackFocus();
	}

	function askForNewFolder(parentId: string | null) {
		nameDialog = { parentId, name: '', error: null };
	}

	function askForNewName(folderId: string) {
		const folder = library.listed.find((candidate) => candidate.id === folderId);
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
			await library.host.createFolder(dialog.parentId, name);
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
			const answer = await questions.askAboutClash({ name, newName, canMerge }, mergeNote);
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
		if (keptId !== undefined && keptId !== folderId && library.chosenFolderId === folderId) {
			openFolderAt(keptId);
		}
	}

	async function renameFolder(folderId: string, name: string) {
		const keptId = await askOnClash(
			(onClash) => library.host.renameFolder(folderId, name, onClash),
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
			(onClash) => library.host.moveFolder(folderId, parentId, line, onClash),
			m.library_merge_move_note(),
			m.library_move_folder_failed()
		);
		if (keptId !== undefined && parentId !== null) expanded.add(parentId);
		followMerge(folderId, keptId);
	}

	async function askToDeleteFolder(folderId: string) {
		const name = library.listed.find((folder) => folder.id === folderId)?.name ?? '';
		const answer = await questions.ask({
			title: m.library_delete_folder(),
			text: m.library_delete_folder_question({ name }),
			note: m.library_delete_folder_note(),
			answers: [{ label: m.library_delete(), destructive: true, value: true }]
		});
		if (answer) {
			await library.host.deleteFolder(folderId).catch((err) => {
				say([folderErrorToast(err, m.library_delete_folder_failed())]);
			});
		}
		giveBackFocus();
	}

	return {
		get nameDialog() {
			return nameDialog;
		},
		menuItems,
		askForNewFolder,
		closeNameDialog,
		submitName,
		moveFolder
	};
}

export type FolderActions = ReturnType<typeof createFolderActions>;
