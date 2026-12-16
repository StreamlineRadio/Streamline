import { m } from './paraglide/messages.js';

const kindOf = (err: unknown) =>
	typeof err === 'object' && err !== null && 'kind' in err ? err.kind : undefined;

/** Why a folder was not added, scanned or removed. `fallback` is for what the user can't help. */
export function folderErrorText(err: unknown, path: string, fallback: string): string {
	switch (kindOf(err)) {
		case 'notAFolder':
			return m.library_not_a_folder({ path });
		case 'unreadableFolder':
			return m.library_unreadable_folder({ path });
		case 'networkPath':
			return m.library_network_path({ path });
		case 'unknownFolder':
			return m.library_unknown_folder({ path });
		case 'scanRefused':
			return m.library_scan_refused({ path });
		default:
			return fallback;
	}
}

/** Why the deck didn't take a song. A file that can't be played is for the deck to tell. */
export function loadErrorText(err: unknown, title: string): string {
	switch (kindOf(err)) {
		case 'playing':
			return m.library_load_playing();
		case 'noEngine':
			return m.library_load_no_engine();
		case 'unknownSong':
			return m.library_load_unknown_song({ title });
		default:
			return m.library_load_failed({ title });
	}
}
