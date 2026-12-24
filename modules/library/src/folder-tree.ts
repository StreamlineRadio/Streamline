/** A folder of the tree, as the host publishes it: its subfolders in the order the user gave them. */
export interface FolderNode {
	id: string;
	name: string;
	children: FolderNode[];
}

/** A folder with where it sits in the tree. */
export interface ListedFolder {
	id: string;
	name: string;
	/** 0 at the top level. */
	depth: number;
	/** `null` at the top level. */
	parentId: string | null;
	/** The names from the top down to this folder, as the menus show it. */
	path: string;
}

/** Every folder in the order the tree shows them, each subfolder under its folder. */
export function listFolders(tree: FolderNode[]): ListedFolder[] {
	const listed: ListedFolder[] = [];
	const visit = (nodes: FolderNode[], parent: ListedFolder | null) => {
		for (const { id, name, children } of nodes) {
			const folder = {
				id,
				name,
				depth: parent ? parent.depth + 1 : 0,
				parentId: parent?.id ?? null,
				path: parent ? `${parent.path} / ${name}` : name
			};
			listed.push(folder);
			visit(children, folder);
		}
	};
	visit(tree, null);
	return listed;
}

/**
 * The folders of `listed` that show: those whose folders above them are all in `expanded`. One
 * pass, since `listed` has every folder after the one that holds it.
 */
export function shownFolders(
	listed: ListedFolder[],
	expanded: ReadonlySet<string>
): ListedFolder[] {
	const unfolded = new Set<string>();
	return listed.filter(({ id, parentId }) => {
		const isShown = parentId === null || unfolded.has(parentId);
		if (isShown && expanded.has(id)) unfolded.add(id);
		return isShown;
	});
}

/** The ids of the folders that hold this one, from the top down. Empty for a folder that is not there. */
export function ancestorIds(tree: FolderNode[], folderId: string): string[] {
	const byId = new Map(listFolders(tree).map((folder) => [folder.id, folder]));
	const ancestors: string[] = [];
	for (let parentId = byId.get(folderId)?.parentId; parentId;) {
		ancestors.unshift(parentId);
		parentId = byId.get(parentId)?.parentId;
	}
	return ancestors;
}

/** Whether `folderId` is `outerId` or one of its subfolders, at any depth. */
export const isInside = (tree: FolderNode[], folderId: string, outerId: string) =>
	folderId === outerId || ancestorIds(tree, folderId).includes(outerId);

/**
 * A line between two rows of the tree, where a dropped folder would land: in `parentId` (the top
 * level for `null`), above the folder `beforeId` or at the bottom of that level for `null`.
 */
export interface FolderLine {
	parentId: string | null;
	beforeId: string | null;
	/** The row the line is drawn at, and at which edge of it. */
	rowId: string;
	edge: 'above' | 'below';
	/** How many levels in the line starts. */
	depth: number;
}

/** One step in, in pixels, per level of the tree. */
export const INDENT = 12;
/** The arrow before the name of a folder, or the space for it, in pixels. */
const ARROW_WIDTH = 20;

/**
 * The level of the tree the pointer is at, `x` pixels from the left of a row: the deepest one whose
 * names start left of the pointer, so left of the name in a row is a level further out.
 */
export const depthAt = (x: number) => Math.max(0, Math.floor((x - ARROW_WIDTH) / INDENT));

/** How much of a row, from its top and from its bottom, counts as its edge. The middle is "into". */
const EDGE_SHARE = 0.25;

/**
 * Which part of a row the pointer is at: the top or bottom edge, where a line goes, or the middle,
 * which means "into this folder". A row that has no height has no edges.
 */
export function rowZone(y: number, top: number, height: number): 'above' | 'inside' | 'below' {
	if (height <= 0) return 'inside';
	if (y - top < height * EDGE_SHARE) return 'above';
	if (y - top > height * (1 - EDGE_SHARE)) return 'below';
	return 'inside';
}

/**
 * The line at the top or bottom edge of a row. The bottom edge of a row whose subfolders show is
 * the line above its first subfolder, and else the line below the row, in its own level. Below the
 * last subfolder of an unfolded folder, that folder ends too, and maybe the ones around it: there
 * `depth`, the level the pointer is at, picks after which of them the line goes.
 */
export function lineAtRow(
	tree: FolderNode[],
	rowId: string,
	edge: 'above' | 'below',
	expanded: ReadonlySet<string>,
	depth: number
): FolderLine | undefined {
	const listed = listFolders(tree);
	const row = listed.find((folder) => folder.id === rowId);
	if (!row) return undefined;
	if (edge === 'above') {
		return { parentId: row.parentId, beforeId: row.id, rowId, edge, depth: row.depth };
	}
	const firstSubfolder = listed.find((folder) => folder.parentId === row.id);
	if (firstSubfolder && expanded.has(row.id)) {
		return { parentId: row.id, beforeId: firstSubfolder.id, rowId, edge, depth: row.depth + 1 };
	}
	const rowBelow = listed
		.slice(listed.indexOf(row) + 1)
		.find((folder) => folder.depth <= row.depth);
	const lineDepth = Math.min(row.depth, Math.max(rowBelow?.depth ?? 0, depth));
	const above = [...ancestorIds(tree, row.id), row.id][lineDepth];
	const { parentId } = listed.find((folder) => folder.id === above) ?? row;
	const siblings = listed.filter((folder) => folder.parentId === parentId);
	const next = siblings[siblings.findIndex((folder) => folder.id === above) + 1];
	return { parentId, beforeId: next?.id ?? null, rowId, edge, depth: lineDepth };
}

/** Whether dropping the folder on the line leaves it where it is. */
export function isSameSpot(tree: FolderNode[], line: FolderLine, folderId: string): boolean {
	const listed = listFolders(tree);
	const folder = listed.find((candidate) => candidate.id === folderId);
	if (!folder || folder.parentId !== line.parentId) return false;
	const siblings = listed.filter((candidate) => candidate.parentId === line.parentId);
	const next = siblings[siblings.indexOf(folder) + 1];
	return line.beforeId === folderId || line.beforeId === (next?.id ?? null);
}
