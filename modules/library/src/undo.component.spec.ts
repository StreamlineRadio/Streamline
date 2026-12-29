import { fireEvent, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import {
	button,
	folderTree,
	messages,
	openToasts,
	pause,
	renderLibrary,
	renderWithSlowMoves,
	row,
	toastWith,
	undone,
	type RenderOptions
} from './library-harness';
import type { SongChange } from './library-state';
import type { LibraryHost, UndoneSongs } from './types';

describe('"Undo" of the last change to the songs of a list', () => {
	const undoButton = () => screen.getByRole('button', { name: 'Undo' });
	const pressUndoKeys = (target: Element) => fireEvent.keyDown(target, { key: 'z', ctrlKey: true });

	it.each<[SongChange, string]>([
		['order', 'Put the songs back where they were'],
		['move', 'Put the songs back where they were'],
		['add', 'Take the added songs out of the folder again'],
		['remove', 'Put the songs back in the folder'],
		['import', 'Take out again what you added. The files stay on your disk.']
	])('undoes "%s" with the button and with Ctrl+Z, in every folder', async (change, title) => {
		const { host } = renderLibrary({ folders: folderTree, undoableSongs: change });
		await row(/Help!/);
		expect(undoButton()).toHaveAttribute('title', title);

		await fireEvent.click(undoButton());
		await fireEvent.click(button('Pop'));
		const allowed = await pressUndoKeys(button('Pop'));
		await pause();

		expect(host.undoSongs).toHaveBeenCalledTimes(2);
		expect(host.undoFolders).not.toHaveBeenCalled();
		expect(host.undoSort).not.toHaveBeenCalled();
		expect(allowed).toBe(false);
		expect(openToasts()).toEqual([]);
	});

	it.each([
		[1, "1 song couldn't go back, because it isn't in the library any more."],
		[1200, "1,200 songs couldn't go back, because they aren't in the library any more."]
	])('says that %i of the songs could not go back', async (count, text) => {
		renderLibrary({
			undoableSongs: 'move',
			undoSongs: async () => undone({ missing: count })
		});
		await row(/Help!/);

		await fireEvent.click(undoButton());

		await vi.waitFor(() => expect(openToasts()).toEqual([toastWith('info', text)]));
	});

	it.each<[string, Partial<UndoneSongs>, string[]]>([
		['one song', { stayingSongs: 1 }, ['1 song stays, because a module added it too.']],
		['songs', { stayingSongs: 1200 }, ['1,200 songs stay, because a module added them too.']],
		[
			'a folder',
			{ stayingFolders: ['Show'] },
			['"Show" stays, because something else was added to it.']
		],
		[
			'songs and folders',
			{ stayingSongs: 2, stayingFolders: ['Show', 'Live', 'Old', 'New', 'News'] },
			[
				'2 songs stay, because a module added them too.',
				'Show, Live, Old and 2 more stay, because something else was added to them.'
			]
		]
	])('says that %s of an add stay', async (_name, staying, texts) => {
		renderLibrary({ undoableSongs: 'import', undoSongs: async () => undone(staying) });
		await row(/Help!/);

		await fireEvent.click(undoButton());

		await vi.waitFor(() =>
			expect(openToasts()).toEqual(texts.map((text) => toastWith('info', text)))
		);
	});

	it('ignores another press while the undo runs, and takes the next one after it', async () => {
		let finish!: (answer: UndoneSongs) => void;
		const undoSongs = vi.fn(() => new Promise<UndoneSongs>((resolve) => (finish = resolve)));
		renderLibrary({ undoableSongs: 'import', undoSongs });
		await row(/Help!/);

		await fireEvent.click(undoButton());
		await fireEvent.click(undoButton());
		await pressUndoKeys(undoButton());
		await pause();
		expect(undoSongs).toHaveBeenCalledOnce();
		finish(undone());
		await pause();

		await fireEvent.click(undoButton());
		await pause();
		expect(undoSongs).toHaveBeenCalledTimes(2);
	});

	it('says why the songs stay when the folder they were in is gone', async () => {
		renderLibrary({
			undoableSongs: 'move',
			undoSongs: vi.fn<LibraryHost['undoSongs']>().mockRejectedValue({ kind: 'folderGone' })
		});
		await row(/Help!/);

		await fireEvent.click(undoButton());

		await vi.waitFor(() =>
			expect(messages()).toHaveTextContent(
				"The songs can't go back, because the folder they were in isn't there any more."
			)
		);
	});

	it.each([
		['keeps the selection', [], 1],
		['keeps the selection when songs leave another list', ['pop'], 1],
		['clears the selection when songs leave the list that shows', ['all-media', 'pop'], 0]
	])('%s', async (_name, leftFolderIds, count) => {
		renderLibrary({
			undoableSongs: 'add',
			undoSongs: async () => undone({ leftFolderIds })
		});
		await fireEvent.click(await row(/Help!/));

		await fireEvent.click(undoButton());
		await pause();

		expect(screen.queryAllByRole('button', { pressed: true })).toHaveLength(count);
	});

	describe('while a press of Alt+Up or Down still moves songs', () => {
		const press = async (title: RegExp, key: 'ArrowUp' | 'ArrowDown') => {
			await fireEvent.keyDown(await row(title), { key, altKey: true });
			await pause();
		};

		it('waits for that press, and drops the ones that wait', async () => {
			const { host, move, finishMove } = renderWithSlowMoves({ undoableSongs: 'order' });
			await fireEvent.click(await row(/Song 2/));
			await fireEvent.click(await row(/Song 6/), { ctrlKey: true });
			await press(/Song 2/, 'ArrowDown');
			await press(/Song 2/, 'ArrowDown');

			await fireEvent.click(undoButton());
			await finishMove(1);
			expect(host.undoSongs).not.toHaveBeenCalled();
			await finishMove(2);

			// The two songs of the first press, and not the second press.
			expect(move).toHaveBeenCalledTimes(2);
			expect(host.undoSongs).toHaveBeenCalledOnce();
		});

		it.each<[string, RenderOptions]>([
			['a sort of the folders', { undoableFolders: 'sort' }],
			['a moved folder', { undoableFolders: 'move' }],
			['a sort of the list', { canUndoSort: true }]
		])('undoes that press and not %s before it', async (_name, options) => {
			const { host, finishMove } = renderWithSlowMoves(options);
			await fireEvent.click(await row(/Song 2/));
			await press(/Song 2/, 'ArrowDown');

			await fireEvent.click(undoButton());
			await pause();
			await finishMove(1);

			expect(host.undoSongs).toHaveBeenCalledOnce();
			expect(host.undoFolders).not.toHaveBeenCalled();
			expect(host.undoSort).not.toHaveBeenCalled();
		});

		it('undoes that press with Ctrl+Z when there was nothing to undo before it', async () => {
			const { host, finishMove } = renderWithSlowMoves();
			await fireEvent.click(await row(/Song 2/));
			await press(/Song 2/, 'ArrowDown');

			const allowed = await pressUndoKeys(await row(/Song 2/));
			await finishMove(1);

			expect(allowed).toBe(false);
			expect(host.undoSongs).toHaveBeenCalledOnce();
		});

		it('undoes the change before it when that press fails', async () => {
			const { host, failMove } = renderWithSlowMoves({ undoableFolders: 'move' });
			await fireEvent.click(await row(/Song 2/));
			await press(/Song 2/, 'ArrowDown');

			await fireEvent.click(undoButton());
			await failMove(1);

			expect(host.undoFolders).toHaveBeenCalledOnce();
			expect(host.undoSongs).not.toHaveBeenCalled();
		});

		it('undoes the change before it when that press moves nothing', async () => {
			let answer!: (entryIds: number[]) => void;
			const entryIds = () => new Promise<number[]>((resolve) => (answer = resolve));
			const { host } = renderWithSlowMoves({ undoableFolders: 'move', entryIds });
			await fireEvent.click(await row(/Song 0/));
			await press(/Song 0/, 'ArrowUp');

			await fireEvent.click(undoButton());
			await pause();
			expect(host.undoFolders).not.toHaveBeenCalled();
			answer([1, 2, 3]);
			await pause();

			expect(host.undoFolders).toHaveBeenCalledOnce();
			expect(host.undoSongs).not.toHaveBeenCalled();
		});

		it('undoes the change after it once it is done', async () => {
			const { host, finishMove } = renderWithSlowMoves({ undoableFolders: 'move' });
			await fireEvent.click(await row(/Song 2/));
			await press(/Song 2/, 'ArrowDown');
			await finishMove(1);

			await fireEvent.click(undoButton());
			await pause();

			expect(host.undoFolders).toHaveBeenCalledOnce();
			expect(host.undoSongs).not.toHaveBeenCalled();
		});
	});
});
