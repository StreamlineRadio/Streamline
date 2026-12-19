import { describe, expect, it } from 'vitest';
import { ancestorIds, isInside, listFolders, type FolderNode } from './folder-tree';

const node = (id: string, children: FolderNode[] = []): FolderNode => ({ id, name: id, children });

const tree = [node('Show', [node('Jingles', [node('Short')]), node('News')]), node('Pop')];

describe('the folder tree', () => {
	it('lists the folders depth first, each with its depth, parent and path', () => {
		expect(listFolders(tree)).toEqual([
			{ id: 'Show', name: 'Show', depth: 0, parentId: null, path: 'Show' },
			{ id: 'Jingles', name: 'Jingles', depth: 1, parentId: 'Show', path: 'Show / Jingles' },
			{
				id: 'Short',
				name: 'Short',
				depth: 2,
				parentId: 'Jingles',
				path: 'Show / Jingles / Short'
			},
			{ id: 'News', name: 'News', depth: 1, parentId: 'Show', path: 'Show / News' },
			{ id: 'Pop', name: 'Pop', depth: 0, parentId: null, path: 'Pop' }
		]);
	});

	it('names the folders above a folder, the top one first', () => {
		expect(ancestorIds(tree, 'Short')).toEqual(['Show', 'Jingles']);
		expect(ancestorIds(tree, 'Pop')).toEqual([]);
		expect(ancestorIds(tree, 'gone')).toEqual([]);
	});

	it('knows whether a folder is a folder or one of its subfolders', () => {
		expect(isInside(tree, 'Show', 'Show')).toBe(true);
		expect(isInside(tree, 'Short', 'Show')).toBe(true);
		expect(isInside(tree, 'News', 'Jingles')).toBe(false);
		expect(isInside(tree, 'Show', 'Short')).toBe(false);
	});
});
