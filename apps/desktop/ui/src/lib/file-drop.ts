export const FILE_DROP_INTERFACE = 'streamline:file-drop@1';

/** Where the user dropped files, in CSS pixels of the window that got the drop, and whether Shift was held. */
export type Dropped = { paths: string[]; x: number; y: number; shift: boolean };

/** The payload of the `dropped` event, or `null` when it is not what the host sends. */
export function readDropped(payload: unknown): Dropped | null {
	if (typeof payload !== 'object' || payload === null) return null;
	const { paths, x, y, shift } = payload as Record<string, unknown>;
	if (!Array.isArray(paths) || !paths.every((path) => typeof path === 'string')) return null;
	if (typeof x !== 'number' || typeof y !== 'number') return null;
	if (typeof shift !== 'boolean') return null;
	return Number.isFinite(x) && Number.isFinite(y) ? { paths, x, y, shift } : null;
}

/** Whether there are files and folders among what is dragged. */
export type Dragged = { files: boolean; folders: boolean };

/** Where the cursor is while files are dragged over the window, in CSS pixels. `dragged` is `null` until the host knows. */
export type Over = { x: number; y: number; dragged: Dragged | null };

/** The `over` field of the drop interface, or `null` when no files are over the window. */
export function readOver(state: Record<string, unknown> | undefined): Over | null {
	const over = state?.over;
	if (typeof over !== 'object' || over === null) return null;
	const { x, y, dragged } = over as Record<string, unknown>;
	return typeof x === 'number' && typeof y === 'number' && Number.isFinite(x) && Number.isFinite(y)
		? { x, y, dragged: readDragged(dragged) }
		: null;
}

function readDragged(dragged: unknown): Dragged | null {
	if (typeof dragged !== 'object' || dragged === null) return null;
	const { files, folders } = dragged as Record<string, unknown>;
	return typeof files === 'boolean' && typeof folders === 'boolean' ? { files, folders } : null;
}
