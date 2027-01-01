import { describe, expect, it } from 'vitest';
import { readLibrary } from './library-state';

describe('readLibrary', () => {
	it('is empty until the host has published the library', () => {
		expect(readLibrary(undefined)).toEqual({
			revision: 0,
			imports: [],
			undoSortFolderId: null,
			undoFolders: null,
			undoSongs: null,
			fileCheck: null,
			folders: undefined
		});
	});

	it('reads how far a check of all files is, while one runs', () => {
		expect(readLibrary({ fileCheckDone: 200, fileCheckTotal: 450 }).fileCheck).toEqual({
			done: 200,
			total: 450
		});
		expect(readLibrary({ fileCheckDone: null, fileCheckTotal: null }).fileCheck).toBeNull();
	});

	it('reads the revision and the adds in the order they run', () => {
		const state = readLibrary({
			revision: 3,
			imports: [
				{ id: 4, state: 'adding', total: 10, done: 4, alreadyThere: 1, unreadable: ['/music/a'] },
				{ id: 5, state: 'waiting', total: null, done: 0, alreadyThere: 0, unreadable: [] }
			]
		});

		expect(state).toEqual({
			revision: 3,
			undoSortFolderId: null,
			undoFolders: null,
			undoSongs: null,
			fileCheck: null,
			folders: [],
			imports: [
				{ id: 4, state: 'adding', total: 10, done: 4, alreadyThere: 1, unreadable: ['/music/a'] },
				{ id: 5, state: 'waiting', total: null, done: 0, alreadyThere: 0, unreadable: [] }
			]
		});
	});

	it('knows every state an add can be in', () => {
		const states = ['waiting', 'adding', 'diskMissing', 'failed'];

		const { imports } = readLibrary({
			imports: states.map((state, id) => ({ id, state, total: null, done: 0, alreadyThere: 0 }))
		});

		expect(imports.map((progress) => progress.state)).toEqual(states);
	});

	it('leaves out what is no add', () => {
		const { imports } = readLibrary({
			imports: [null, 'adding', { id: 'x', state: 'adding' }, { id: 1, state: 'unknown' }]
		});

		expect(imports).toEqual([]);
	});

	it('counts what the host does not say as zero', () => {
		expect(readLibrary({ imports: [{ id: 1, state: 'adding' }] }).imports).toEqual([
			{ id: 1, state: 'adding', total: null, done: 0, alreadyThere: 0, unreadable: [] }
		]);
	});

	it('reads whether the last sort of folders can be undone', () => {
		expect(readLibrary({ undoFolders: 'sort' }).undoFolders).toBe('sort');
		expect(readLibrary({ undoFolders: 'move' }).undoFolders).toBe('move');
		expect(readLibrary({ undoFolders: 'yes' }).undoFolders).toBeNull();
		expect(readLibrary({}).undoFolders).toBeNull();
	});

	it('reads which change to the songs of a list can be undone, if there is one', () => {
		for (const change of ['order', 'move', 'add', 'remove']) {
			expect(readLibrary({ undoSongs: change }).undoSongs).toBe(change);
		}
		expect(readLibrary({ undoSongs: 'yes' }).undoSongs).toBeNull();
		expect(readLibrary({ undoSongs: null }).undoSongs).toBeNull();
		expect(readLibrary({}).undoSongs).toBeNull();
	});

	it('reads the list whose sort can be undone, if there is one', () => {
		expect(readLibrary({ undoSortFolderId: 'all-media' }).undoSortFolderId).toBe('all-media');
		expect(readLibrary({ undoSortFolderId: null }).undoSortFolderId).toBeNull();
		expect(readLibrary({ undoSortFolderId: 7 }).undoSortFolderId).toBeNull();
		expect(readLibrary({}).undoSortFolderId).toBeNull();
	});

	it('reads the folders that could not be read, and nothing else the host puts there', () => {
		const { imports } = readLibrary({
			imports: [{ id: 1, state: 'adding', unreadable: ['/music/a', 3, null, '/music/b'] }]
		});

		expect(imports[0].unreadable).toEqual(['/music/a', '/music/b']);
		expect(
			readLibrary({ imports: [{ id: 1, state: 'adding', unreadable: 'x' }] }).imports[0].unreadable
		).toEqual([]);
	});

	it('reads the folder tree, and leaves out what is no folder', () => {
		const { folders } = readLibrary({
			folders: [
				{
					id: 'show',
					name: 'Show',
					children: [{ id: 'jingles', name: 'Jingles', children: [] }, { id: 3 }, 'x']
				},
				{ id: 'pop', name: 'Pop' },
				null
			]
		});

		expect(folders).toEqual([
			{
				id: 'show',
				name: 'Show',
				children: [{ id: 'jingles', name: 'Jingles', children: [] }]
			},
			{ id: 'pop', name: 'Pop', children: [] }
		]);
		expect(readLibrary({ folders: 'x' }).folders).toEqual([]);
	});
});
