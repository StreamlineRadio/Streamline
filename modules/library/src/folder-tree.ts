/** A folder of the tree, as the host publishes it: its subfolders in name order. */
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
