import type { FolderLine, ListedFolder } from './folder-tree';
import { m } from './paraglide/messages.js';
import type { Selection } from './selection.svelte';
import {
	ALL_MEDIA,
	type AddRequest,
	type DeleteItems,
	type DeleteOutcome,
	type FolderChoice,
	type FolderClash,
	type LibraryHost
} from './types';
import {
	addErrorToasts,
	changeErrorToast,
	deleteFailureToasts,
	failure,
	skippedToasts,
	success,
	type Said
} from './words';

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

/** What the questions use of the Library. */
interface QuestionsContext {
	readonly host: LibraryHost;
	readonly listed: ListedFolder[];
	readonly openFolder: ListedFolder | undefined;
	readonly shownFolderId: string;
	readonly askBeforeRemoving: boolean;
	selection: Selection;
	numbers: Intl.NumberFormat;
	say(toasts: Said[]): void;
	giveBackFocus(): void;
}

/** The questions the Library asks in a dialog, and what happens to the files on each answer. */
export function createQuestions(library: QuestionsContext) {
	const { selection, numbers, say, giveBackFocus } = library;
	let asking = $state<Asking>();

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
			check = await library.host.checkAdd(folderId, paths);
		} catch (err) {
			say(addErrorToasts(err));
			return;
		}
		let keepSubfolders = false;
		if (asFolders ? check.hasSubfolders : check.folders.length > 0) {
			const folderCount = check.folders.length;
			const count = { count: folderCount, total: numbers.format(folderCount) };
			const list =
				library.listed.find((folder) => folder.id === folderId)?.name ?? m.library_all_media();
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
		return library.host
			.add(request)
			.then((skipped) => say(skippedToasts(skipped)))
			.catch((err) => say(addErrorToasts(err)));
	}

	/** Takes the selected songs out of the library, in a folder as well as in All media. */
	async function askToRemoveFromLibrary() {
		const folderId = library.shownFolderId;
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
					? library.host.remove(ALL_MEDIA, entryIds)
					: library.host.removeFromLibrary(folderId, entryIds));
				selection.clear();
			} catch (err) {
				say([changeErrorToast(err, m.library_remove_failed())]);
			}
		}
		giveBackFocus();
	}

	/** "Delete from device": asks first, with "Delete permanently" off, then deletes the files of the selected songs. */
	async function askToDeleteFromDevice() {
		const items: DeleteItems = {
			kind: 'entries',
			folderId: library.shownFolderId,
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
			outcome = await library.host.deleteFromDevice(items, permanently);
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
		const folderId = library.shownFolderId;
		const entryIds = selection.ids;
		const count = entryIds.length;
		if (library.askBeforeRemoving) {
			const answer = await ask({
				title: m.library_remove_from_folder(),
				text: m.library_remove_from_folder_question({
					count,
					total: numbers.format(count),
					folder: library.openFolder?.name ?? ''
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
				library.host.stopAskingBeforeRemoving().catch((err) => {
					console.warn('cannot save "Don\'t ask again"', err);
					say([failure(m.library_dont_ask_failed())]);
				});
			}
		}
		try {
			await library.host.remove(folderId, entryIds);
			selection.clear();
		} catch (err) {
			say([changeErrorToast(err, m.library_remove_from_folder_failed())]);
		}
		giveBackFocus();
	}

	return {
		get asking() {
			return asking;
		},
		ask,
		askAboutClash,
		add,
		askToRemoveFromLibrary,
		askToDeleteFromDevice,
		askToRemoveFromFolder
	};
}

export type Questions = ReturnType<typeof createQuestions>;
