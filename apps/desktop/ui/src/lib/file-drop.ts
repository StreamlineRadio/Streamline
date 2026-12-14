export const FILE_DROP_INTERFACE = 'streamline:file-drop@1';

/** Where the user dropped files, in CSS pixels of the window that got the drop. */
export type Dropped = { paths: string[]; x: number; y: number };

/** The payload of the `dropped` event, or `null` when it is not what the host sends. */
export function readDropped(payload: unknown): Dropped | null {
	if (typeof payload !== 'object' || payload === null) return null;
	const { paths, x, y } = payload as Record<string, unknown>;
	if (!Array.isArray(paths) || !paths.every((path) => typeof path === 'string')) return null;
	if (typeof x !== 'number' || typeof y !== 'number') return null;
	return Number.isFinite(x) && Number.isFinite(y) ? { paths, x, y } : null;
}
