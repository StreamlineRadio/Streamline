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
	toastWith
} from './library-harness';
import type { SongChange } from './library-state';
import type { LibraryHost } from './types';

describe('"Undo" of the last change to the songs of a list', () => {
	const undoButton = () => screen.getByRole('button', { name: 'Undo' });
	const pressUndoKeys = (target: Element) => fireEvent.keyDown(target, { key: 'z', ctrlKey: true });

	it.each<[SongChange, string]>([
		['order', 'Put the songs back where they were'],
		['move', 'Put the songs back where they were'],
		['add', 'Take the added songs out of the folder again'],
		['remove', 'Put the songs back in the folder']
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
			undoSongs: async () => ({ missing: count, leftFolderId: null })
		});
		await row(/Help!/);

		await fireEvent.click(undoButton());

		await vi.waitFor(() => expect(openToasts()).toEqual([toastWith('info', text)]));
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
		['keeps the selection', null, 1],
		['keeps the selection when songs leave another list', 'pop', 1],
		['clears the selection when songs leave the list that shows', 'all-media', 0]
	])('%s', async (_name, leftFolderId, count) => {
		renderLibrary({
			undoableSongs: 'add',
			undoSongs: async () => ({ missing: 0, leftFolderId })
		});
		await fireEvent.click(await row(/Help!/));

		await fireEvent.click(undoButton());
		await pause();

		expect(screen.queryAllByRole('button', { pressed: true })).toHaveLength(count);
	});

	it('waits for the press of Alt+Up or Down that runs, and drops the ones that wait', async () => {
		const undoSongs = vi.fn<LibraryHost['undoSongs']>(async () => ({
			missing: 0,
			leftFolderId: null
		}));
		const { move, finishMove } = renderWithSlowMoves({ undoableSongs: 'order', undoSongs });
		const press = async () => {
			await fireEvent.keyDown(await row(/Song 2/), { key: 'ArrowDown', altKey: true });
			await pause();
		};
		await fireEvent.click(await row(/Song 2/));
		await fireEvent.click(await row(/Song 6/), { ctrlKey: true });
		await press();
		await press();

		await fireEvent.click(undoButton());
		await finishMove(1);
		expect(undoSongs).not.toHaveBeenCalled();
		await finishMove(2);

		// The two songs of the first press, and not the second press.
		expect(move).toHaveBeenCalledTimes(2);
		expect(undoSongs).toHaveBeenCalledOnce();
	});
});
