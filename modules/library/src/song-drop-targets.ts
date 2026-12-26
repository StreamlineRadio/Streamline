import { elementUnderToasts } from '@streamline/components/internal';
import type { Position } from './types';

/** Where dragged songs land: at a line of a list, or at its bottom for `null`. */
export interface Landing {
	folderId: string;
	line: number | null;
}

/** A Library window that songs dragged from another Library window can be dropped on. */
export interface SongDropTarget {
	/** Whether the element is in this window. */
	holds(element: Element): boolean;
	/**
	 * Shows where songs from the list `fromFolderId` would land at `position`, and says where that is.
	 * `null` when they can't land there. A `null` position takes the line away again.
	 */
	hover(position: Position | null, fromFolderId: string): Landing | null;
}

// All Library windows are in one page, so a drag in one of them can reach the others through here.
const targets = new Set<SongDropTarget>();

/** Returns the function that takes the window away again. */
export function addSongDropTarget(target: SongDropTarget): () => void {
	targets.add(target);
	return () => targets.delete(target);
}

/** The Library window under `position`, if it is another one than `from`. */
export function songDropTargetAt(
	position: Position,
	from: SongDropTarget
): SongDropTarget | undefined {
	const under = elementUnderToasts(position.x, position.y);
	if (!under) return undefined;
	return [...targets].find((target) => target !== from && target.holds(under));
}
