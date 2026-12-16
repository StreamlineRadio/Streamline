import type { Scan } from './types';

/** The store interface the host publishes the folders in. */
export const LIBRARY_INTERFACE = 'streamline:library@1';
/** The store interface of the scan of a folder, with the folder as the instance. */
export const SCAN_INTERFACE = 'streamline:library-scan@1';

export type LibraryState = {
	folders: string[];
	/** Changes whenever a search may find other songs than before. */
	revision: number;
};

type Fields = Record<string, unknown>;

const count = (value: unknown) => (typeof value === 'number' ? value : 0);

export function readLibrary(state: Fields | undefined): LibraryState {
	const folders = Array.isArray(state?.folders) ? state.folders : [];
	return {
		folders: folders.filter((folder) => typeof folder === 'string'),
		revision: count(state?.revision)
	};
}

/** `null` when no scan runs. */
export function readScan(state: Fields | undefined): Scan | null {
	if (state?.scanning !== true) return null;
	return {
		total: typeof state.total === 'number' ? state.total : null,
		scanned: count(state.scanned)
	};
}
