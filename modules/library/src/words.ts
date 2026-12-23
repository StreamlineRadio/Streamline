import { m } from './paraglide/messages.js';
import { getLocale } from './paraglide/runtime.js';

/** How many of the folders that can't be read the message names. It counts the rest. */
const NAMED_FOLDERS = 3;

const kindOf = (err: unknown) =>
	typeof err === 'object' && err !== null && 'kind' in err ? err.kind : undefined;

function refusedPathText(refused: unknown): string {
	const { path, reason } = (typeof refused === 'object' && refused !== null ? refused : {}) as {
		path?: unknown;
		reason?: unknown;
	};
	const shown = typeof path === 'string' ? path : '';
	switch (reason) {
		case 'notHandedOver':
			return m.library_not_handed_over({ path: shown });
		case 'networkPath':
			return m.library_network_path({ path: shown });
		case 'notFound':
			return m.library_not_found({ path: shown });
		default:
			return m.library_unreadable({ path: shown });
	}
}

/** One line for each path that an add left out. */
export const skippedTexts = (skipped: unknown[]): string[] => skipped.map(refusedPathText);

/** What the window says about the folders under an added folder that can't be read: one text for all. */
export function unreadableText(folders: string[]): string {
	if (folders.length === 1) return m.library_unreadable({ path: folders[0] });
	if (folders.length <= NAMED_FOLDERS) {
		return m.library_unreadable_folders({
			paths: folders.slice(0, -1).join(', '),
			last: folders[folders.length - 1]
		});
	}
	return m.library_unreadable_more({
		paths: folders.slice(0, NAMED_FOLDERS).join(', '),
		total: (folders.length - NAMED_FOLDERS).toLocaleString(getLocale())
	});
}

/** Why the files and folders were not added: one line for each path that can't be, else one. */
export function addErrorTexts(err: unknown): string[] {
	if (kindOf(err) === 'pathsRefused' && Array.isArray((err as { paths?: unknown }).paths)) {
		return skippedTexts((err as { paths: unknown[] }).paths);
	}
	return [kindOf(err) === 'busy' ? m.library_busy() : m.library_add_failed()];
}

/** Why no deck took a song. A file that can't be played is for its deck to tell. */
export function loadErrorText(err: unknown, title: string): string {
	switch (kindOf(err)) {
		case 'playing':
			return m.library_load_playing();
		case 'noDeck':
			return m.library_load_no_deck();
		case 'noEngine':
			return m.library_load_no_engine();
		case 'unknownSong':
			return m.library_load_unknown_song({ title });
		default:
			return m.library_load_failed({ title });
	}
}

/** Why a change to the list failed. A reason the user can act on says so, else `fallback`. */
export function changeErrorText(err: unknown, fallback: string): string {
	switch (kindOf(err)) {
		case 'busy':
			return m.library_busy();
		case 'listChanged':
			return m.library_list_changed();
		case 'nothingToUndo':
			return m.library_nothing_to_undo();
		default:
			return fallback;
	}
}
