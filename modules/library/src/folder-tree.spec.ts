import { describe, expect, it } from 'vitest';
import {
	ancestorIds,
	isInside,
	isSameSpot,
	lineAtRow,
	listFolders,
	rowZone,
	shownFolders,
	type FolderNode
} from './folder-tree';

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

	it('shows the folders whose folders above it are all unfolded, in the order of the tree', () => {
		const listed = listFolders(tree);
		const shownIds = (...unfolded: string[]) =>
			shownFolders(listed, new Set(unfolded)).map((folder) => folder.id);

		expect(shownIds()).toEqual(['Show', 'Pop']);
		expect(shownIds('Show')).toEqual(['Show', 'Jingles', 'News', 'Pop']);
		expect(shownIds('Jingles')).toEqual(['Show', 'Pop']);
		expect(shownIds('Show', 'Jingles')).toEqual(['Show', 'Jingles', 'Short', 'News', 'Pop']);
	});

	it('knows whether a folder is a folder or one of its subfolders', () => {
		expect(isInside(tree, 'Show', 'Show')).toBe(true);
		expect(isInside(tree, 'Short', 'Show')).toBe(true);
		expect(isInside(tree, 'News', 'Jingles')).toBe(false);
		expect(isInside(tree, 'Show', 'Short')).toBe(false);
	});

	describe('a line between rows', () => {
		const none = new Set<string>();

		it('lands above a row, in the level of that row', () => {
			expect(lineAtRow(tree, 'Jingles', 'above', none)).toEqual({
				parentId: 'Show',
				beforeId: 'Jingles',
				rowId: 'Jingles',
				edge: 'above',
				depth: 1
			});
			expect(lineAtRow(tree, 'Show', 'above', none)).toMatchObject({
				parentId: null,
				beforeId: 'Show',
				depth: 0
			});
		});

		it('lands below a row, above the next folder in its level or at the bottom of it', () => {
			expect(lineAtRow(tree, 'Jingles', 'below', none)).toMatchObject({
				parentId: 'Show',
				beforeId: 'News',
				depth: 1
			});
			expect(lineAtRow(tree, 'News', 'below', none)).toMatchObject({
				parentId: 'Show',
				beforeId: null,
				depth: 1
			});
			expect(lineAtRow(tree, 'Pop', 'below', none)).toMatchObject({
				parentId: null,
				beforeId: null,
				depth: 0
			});
		});

		it('lands above the first subfolder when it is the bottom edge of a folder that shows them', () => {
			expect(lineAtRow(tree, 'Show', 'below', new Set(['Show']))).toEqual({
				parentId: 'Show',
				beforeId: 'Jingles',
				rowId: 'Show',
				edge: 'below',
				depth: 1
			});
			expect(lineAtRow(tree, 'Show', 'below', none)).toMatchObject({
				parentId: null,
				beforeId: 'Pop',
				depth: 0
			});
			expect(lineAtRow(tree, 'Pop', 'below', new Set(['Pop']))).toMatchObject({ beforeId: null });
		});

		it('is nowhere for a row that is not there', () => {
			expect(lineAtRow(tree, 'gone', 'above', none)).toBeUndefined();
		});

		it('says that a folder dropped right above or below itself stays where it is', () => {
			const at = (parentId: string | null, beforeId: string | null) =>
				({ parentId, beforeId, rowId: '', edge: 'above', depth: 0 }) as const;

			expect(isSameSpot(tree, at('Show', 'Jingles'), 'Jingles')).toBe(true);
			expect(isSameSpot(tree, at('Show', 'News'), 'Jingles')).toBe(true);
			expect(isSameSpot(tree, at('Show', null), 'News')).toBe(true);
			expect(isSameSpot(tree, at('Show', null), 'Jingles')).toBe(false);
			expect(isSameSpot(tree, at(null, 'Show'), 'Jingles')).toBe(false);
			expect(isSameSpot(tree, at('Show', 'News'), 'Pop')).toBe(false);
		});
	});

	describe('the parts of a row', () => {
		it('has an edge at its top and at its bottom, and the middle is inside', () => {
			expect(rowZone(100, 100, 28)).toBe('above');
			expect(rowZone(106, 100, 28)).toBe('above');
			expect(rowZone(107, 100, 28)).toBe('inside');
			expect(rowZone(114, 100, 28)).toBe('inside');
			expect(rowZone(121, 100, 28)).toBe('inside');
			expect(rowZone(122, 100, 28)).toBe('below');
			expect(rowZone(127, 100, 28)).toBe('below');
		});

		it('has no edges when it has no height', () => {
			expect(rowZone(0, 0, 0)).toBe('inside');
			expect(rowZone(40, 0, 0)).toBe('inside');
		});
	});
});
