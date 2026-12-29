import type { ModuleToast } from '@streamline/components';
import { m } from './paraglide/messages.js';
import type { DeleteOutcome, DeleteProblem, UndoneSongs } from './types';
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

/** How a message says one name, and how it says two or more with their number and first names. */
interface Wording {
	say: (text: string) => Said;
	one: (name: string) => string;
	many: (total: string, names: string) => string;
}

/** The names in a message: all of up to 3, else the first 3 and how many more there are. */
function namesIn(names: string[]) {
	if (names.length > NAMED_FOLDERS) {
		return m.library_names_more({
			names: names.slice(0, NAMED_FOLDERS).join(', '),
			total: (names.length - NAMED_FOLDERS).toLocaleString(getLocale())
		});
	}
	return m.library_names_and({
		names: names.slice(0, -1).join(', '),
		last: names[names.length - 1]
	});
}

/** One message for each reason, in the order the reasons first come: one name as it is, more with their number. */
function onePerReason(
	reasons: { reason: string; name: string }[],
	wordings: Record<string, Wording>,
	fallback: string
): Said[] {
	const namesOfReason = new Map<string, string[]>();
	for (const { reason, name } of reasons) {
		const known = Object.hasOwn(wordings, reason) ? reason : fallback;
		namesOfReason.set(known, [...(namesOfReason.get(known) ?? []), name]);
	}
	return [...namesOfReason].map(([reason, names]) => {
		const { say, one, many } = wordings[reason];
		return say(
			names.length === 1
				? one(names[0])
				: many(names.length.toLocaleString(getLocale()), namesIn(names))
		);
	});
}

const REFUSED_PATHS: Record<string, Wording> = {
	notHandedOver: {
		say: warning,
		one: (path) => m.library_not_handed_over({ path }),
		many: (total, names) => m.library_many_not_handed_over({ total, names })
	},
	networkPath: {
		say: warning,
		one: (path) => m.library_network_path({ path }),
		many: (total, names) => m.library_many_network_path({ total, names })
	},
	notFound: {
		say: failure,
		one: (path) => m.library_not_found({ path }),
		many: (total, names) => m.library_many_not_found({ total, names })
	},
	notAudio: {
		say: warning,
		one: (path) => m.library_not_audio({ path }),
		many: (total, names) => m.library_many_not_audio({ total, names })
	},
	unreadable: {
		say: failure,
		one: (path) => m.library_unreadable({ path }),
		many: (total, names) => m.library_many_unreadable({ total, names })
	}
};

/** One message for each reason that an add left paths out, with the first of those paths. */
export const skippedToasts = (skipped: unknown[]): Said[] =>
	onePerReason(
		skipped.map((refused) => {
			const { path, reason } = (typeof refused === 'object' && refused !== null ? refused : {}) as {
				path?: unknown;
				reason?: unknown;
			};
			return { reason: String(reason), name: typeof path === 'string' ? path : '' };
		}),
		REFUSED_PATHS,
		'unreadable'
	);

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

const STAYING_FILES: Record<DeleteProblem, Wording> = {
	inDeck: {
		say: warning,
		one: (title) => m.library_delete_in_deck({ title }),
		many: (total, names) => m.library_many_delete_in_deck({ total, names })
	},
	gone: {
		say: failure,
		one: (title) => m.library_delete_gone({ title }),
		many: (total, names) => m.library_many_delete_gone({ total, names })
	},
	inUse: {
		say: warning,
		one: (title) => m.library_delete_in_use({ title }),
		many: (total, names) => m.library_many_delete_in_use({ total, names })
	},
	noTrash: {
		say: warning,
		one: (title) => m.library_delete_no_trash({ title }),
		many: (total, names) => m.library_many_delete_no_trash({ total, names })
	},
	failed: {
		say: failure,
		one: (title) => m.library_delete_file_failed({ title }),
		many: (total, names) => m.library_many_delete_file_failed({ total, names })
	}
};

/** Why the files that a delete left alone stay: one message for each reason, with the first of the songs. */
export const deleteFailureToasts = (failed: DeleteOutcome['failed']): Said[] =>
	onePerReason(
		failed.map(({ title, reason }) => ({ reason, name: title })),
		STAYING_FILES,
		'failed'
	);

/** Why no deck took a song. A file that can't be played is for its deck to tell. */
export function loadErrorToast(err: unknown, title: string): Said {
	switch (kindOf(err)) {
		case 'playing':
			return warning(m.library_load_playing());
		case 'noDeck':
			return warning(m.library_load_no_deck());
		case 'deckGone':
			return warning(m.library_load_deck_gone({ title }));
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

/** Why "Undo" left a moved folder where it is. */
function cannotGoBackToast(refused: { name?: unknown; problem?: unknown }, fallback: string): Said {
	const name = typeof refused.name === 'string' ? refused.name : '';
	switch (refused.problem) {
		case 'folderGone':
			return warning(m.library_folder_back_gone({ name }));
		case 'parentGone':
			return warning(m.library_folder_back_parent_gone({ name }));
		case 'nameTaken':
			return warning(m.library_folder_back_name_taken({ name }));
		case 'notAllThere':
			return warning(m.library_folder_back_not_all_there({ name }));
		case 'stillAdding':
			return warning(m.library_folder_back_still_adding({ name }));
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
		case 'folderCannotGoBack':
			return cannotGoBackToast(err as { name?: unknown; problem?: unknown }, fallback);
		default:
			return changeErrorToast(err, fallback);
	}
}

/** Why "Undo" left the songs of a list where they are. */
export function undoSongsErrorToast(err: unknown): Said {
	return kindOf(err) === 'folderGone'
		? warning(m.library_undo_songs_folder_gone())
		: changeErrorToast(err, m.library_undo_songs_failed());
}

/** What the window says about what "Undo" couldn't put back, or left where it is. */
export function undoneToasts({ missing, stayingSongs, stayingFolders }: UndoneSongs): Said[] {
	const said: Said[] = [];
	const count = (songs: number) => ({ count: songs, total: songs.toLocaleString(getLocale()) });
	if (missing > 0) said.push(information(m.library_songs_back_without(count(missing))));
	if (stayingSongs > 0) said.push(information(m.library_added_songs_stay(count(stayingSongs))));
	if (stayingFolders.length > 0) {
		said.push(
			information(
				stayingFolders.length === 1
					? m.library_added_folder_stays({ name: stayingFolders[0] })
					: m.library_added_folders_stay({ names: namesIn(stayingFolders) })
			)
		);
	}
	return said;
}

/** The name a taken folder name can be changed to, if the host said one. */
export function freeName(err: unknown): string | undefined {
	if (kindOf(err) !== 'folderNameTaken') return undefined;
	const { newName } = err as { newName?: unknown };
	return typeof newName === 'string' ? newName : undefined;
}
