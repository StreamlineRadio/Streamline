import type { ModuleToast } from '@streamline/components';
import { m } from './paraglide/messages.js';
import type { DeleteOutcome } from './types';
import { getLocale } from './paraglide/runtime.js';

/** How many of the folders that can't be read the message names. It counts the rest. */
const NAMED_FOLDERS = 3;

/**
 * What the window says. A refusal the user can fix is a warning, something that went wrong an error.
 * A result is information or success, and the window says those itself.
 */
export type Said = Pick<ModuleToast, 'kind' | 'text'>;

export const warning = (text: string): Said => ({ kind: 'warning', text });
export const failure = (text: string): Said => ({ kind: 'error', text });
export const information = (text: string): Said => ({ kind: 'info', text });
export const success = (text: string): Said => ({ kind: 'success', text });

const kindOf = (err: unknown) =>
	typeof err === 'object' && err !== null && 'kind' in err ? err.kind : undefined;

function refusedPathToast(refused: unknown): Said {
	const { path, reason } = (typeof refused === 'object' && refused !== null ? refused : {}) as {
		path?: unknown;
		reason?: unknown;
	};
	const shown = typeof path === 'string' ? path : '';
	switch (reason) {
		case 'notHandedOver':
			return warning(m.library_not_handed_over({ path: shown }));
		case 'networkPath':
			return warning(m.library_network_path({ path: shown }));
		case 'notFound':
			return failure(m.library_not_found({ path: shown }));
		case 'notAudio':
			return warning(m.library_not_audio({ path: shown }));
		default:
			return failure(m.library_unreadable({ path: shown }));
	}
}

/** One message for each path that an add left out. */
export const skippedToasts = (skipped: unknown[]): Said[] => skipped.map(refusedPathToast);

/** What the window says about the folders under an added folder that can't be read: one message for all. */
export function unreadableToast(folders: string[]): Said {
	if (folders.length === 1) return failure(m.library_unreadable({ path: folders[0] }));
	if (folders.length <= NAMED_FOLDERS) {
		return failure(
			m.library_unreadable_folders({
				paths: folders.slice(0, -1).join(', '),
				last: folders[folders.length - 1]
			})
		);
	}
	return failure(
		m.library_unreadable_more({
			paths: folders.slice(0, NAMED_FOLDERS).join(', '),
			total: (folders.length - NAMED_FOLDERS).toLocaleString(getLocale())
		})
	);
}

/** Why the files and folders were not added: one message for each path that can't be, else one. */
export function addErrorToasts(err: unknown): Said[] {
	if (kindOf(err) === 'pathsRefused' && Array.isArray((err as { paths?: unknown }).paths)) {
		return skippedToasts((err as { paths: unknown[] }).paths);
	}
	return [kindOf(err) === 'busy' ? warning(m.library_busy()) : failure(m.library_add_failed())];
}

/** Why a located file was refused. */
export function locateErrorToasts(err: unknown): Said[] {
	if (kindOf(err) === 'pathsRefused' && Array.isArray((err as { paths?: unknown }).paths)) {
		return skippedToasts((err as { paths: unknown[] }).paths);
	}
	return [changeErrorToast(err, m.library_locate_failed())];
}

/** Why each file that a delete left alone stays. */
export const deleteFailureToasts = (failed: DeleteOutcome['failed']): Said[] =>
	failed.map(({ title, reason }) => {
		switch (reason) {
			case 'inDeck':
				return warning(m.library_delete_in_deck({ title }));
			case 'gone':
				return failure(m.library_delete_gone({ title }));
			case 'inUse':
				return warning(m.library_delete_in_use({ title }));
			case 'noTrash':
				return warning(m.library_delete_no_trash({ title }));
			default:
				return failure(m.library_delete_file_failed({ title }));
		}
	});

/** Why no deck took a song. A file that can't be played is for its deck to tell. */
export function loadErrorToast(err: unknown, title: string): Said {
	switch (kindOf(err)) {
		case 'playing':
			return warning(m.library_load_playing());
		case 'noDeck':
			return warning(m.library_load_no_deck());
		case 'noEngine':
			return failure(m.library_load_no_engine());
		case 'unknownSong':
			return failure(m.library_load_unknown_song({ title }));
		default:
			return failure(m.library_load_failed({ title }));
	}
}

/** Why a change to the list failed. A reason the user can act on says so, else `fallback`. */
export function changeErrorToast(err: unknown, fallback: string): Said {
	switch (kindOf(err)) {
		case 'busy':
			return warning(m.library_busy());
		case 'listChanged':
			return warning(m.library_list_changed());
		case 'nothingToUndo':
			return warning(m.library_nothing_to_undo());
		default:
			return failure(fallback);
	}
}

/** Why a folder change was refused. A reason the user can act on says so, else `fallback`. */
export function folderErrorToast(err: unknown, fallback: string): Said {
	switch (kindOf(err)) {
		case 'folderNameTaken': {
			const { name, canMerge } = err as { name?: unknown; canMerge?: unknown };
			return warning(
				canMerge === false
					? m.library_name_of_all_media()
					: m.library_name_taken({ name: typeof name === 'string' ? name : '' })
			);
		}
		case 'folderNameEmpty':
			return warning(m.library_folder_name_empty());
		case 'folderGone':
			return failure(m.library_folder_gone());
		case 'folderIntoItself':
			return warning(m.library_folder_into_itself());
		case 'mergeIntoOuterFolder':
			return warning(m.library_merge_into_outer_folder());
		default:
			return changeErrorToast(err, fallback);
	}
}

/** The name a taken folder name can be changed to, if the host said one. */
export function freeName(err: unknown): string | undefined {
	if (kindOf(err) !== 'folderNameTaken') return undefined;
	const { newName } = err as { newName?: unknown };
	return typeof newName === 'string' ? newName : undefined;
}
