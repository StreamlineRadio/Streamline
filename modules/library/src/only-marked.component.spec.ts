import { fireEvent, screen, within } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import {
	dragBy,
	dropLine,
	folderTree,
	importing,
	item,
	list,
	onRow,
	pageAt,
	pause,
	refreshList,
	renderLibrary,
	row,
	songList,
	showToast,
	type RenderOptions
} from './library-harness';
import type { LibraryHost, LibraryItem } from './types';

const ITEM = "Show only songs that can't play";

const gone = item(3, { title: 'Gone', missing: true });
const broken = item(5, { title: 'Broken', unplayable: true });
const marked = (count: number) =>
	Array.from({ length: count }, (_, index) => item(index, { missing: true }));

/** What the host answers waits from `hold` on until `release`, with the list as it was when asked. */
function holding() {
	let held: Promise<void> | undefined;
	let release = () => {};
	return {
		hold: () => (held = new Promise((resolve) => (release = resolve))),
		release: () => {
			held = undefined;
			release();
		},
		answer: async <Answer>(answer: Answer) => {
			await held;
			return answer;
		}
	};
}

/** A list of ten songs, of which the ones in `songs` have a mark. */
function renderWithMarks(songs: LibraryItem[] = [gone, broken], options: RenderOptions = {}) {
	let current = songs;
	const pageAnswers = holding();
	const entryIdAnswers = holding();
	const view = renderLibrary({
		total: 10,
		first: [],
		page: vi.fn<LibraryHost['page']>(async (_folderId, _text, offset, onlyMarked) =>
			pageAnswers.answer(onlyMarked ? pageAt(offset, current.length, current) : pageAt(offset, 10))
		),
		entryIds: vi.fn<LibraryHost['entryIds']>(async (_folderId, _text, offset, count, onlyMarked) =>
			entryIdAnswers.answer(
				(onlyMarked
					? current.map((song) => song.entryId)
					: Array.from({ length: 10 }, (_, index) => index + 1)
				).slice(offset, offset + count)
			)
		),
		...options
	});
	return {
		...view,
		pageAnswers,
		entryIdAnswers,
		marksChange: (next: LibraryItem[]) => (current = next)
	};
}

const openMenu = () => fireEvent.click(screen.getByRole('button', { name: 'Menu' }));
const menuToggle = () => screen.getByRole('menuitemcheckbox', { name: ITEM });

async function toggle() {
	await openMenu();
	await fireEvent.click(menuToggle());
	await pause();
}

const shownTitles = () =>
	within(songList())
		.queryAllByRole('listitem')
		.map((entry) => entry.querySelector('.text-sm')!.textContent!.trim());
const status = () => document.querySelector<HTMLElement>('[data-library-status] p')!.textContent;
const showAll = () => screen.queryByRole('button', { name: 'Show all songs' });

describe("Library, with only the songs that can't play", () => {
	it('is a menu item with a check, off at the start, that lists only the songs with a mark', async () => {
		const { host } = renderWithMarks();
		await row(/Song 0/);
		await openMenu();
		expect(menuToggle()).toHaveAttribute('aria-checked', 'false');

		await fireEvent.click(menuToggle());
		await pause();

		expect(shownTitles()).toEqual(['Gone', 'Broken']);
		expect(host.page).toHaveBeenLastCalledWith('all-media', '', 0, true);
		await openMenu();
		expect(menuToggle()).toHaveAttribute('aria-checked', 'true');

		await fireEvent.click(menuToggle());
		await pause();

		expect(shownTitles()).toHaveLength(10);
		expect(host.page).toHaveBeenLastCalledWith('all-media', '', 0, false);
	});

	it('says on the line under the list that it is on, with a button that turns it off', async () => {
		renderWithMarks();
		await row(/Song 0/);
		expect(status()).toBe('10 songs');
		expect(showAll()).toBeNull();

		await toggle();

		expect(status()).toBe("2 songs that can't play");
		expect(showAll()!.closest('[data-library-status]')).not.toBeNull();

		await fireEvent.click(showAll()!);
		await pause();

		expect(status()).toBe('10 songs');
		expect(shownTitles()).toHaveLength(10);
		expect(showAll()).toBeNull();
	});

	it('counts one song as one', async () => {
		renderWithMarks([gone]);
		await row(/Song 0/);

		await toggle();

		expect(status()).toBe("1 song that can't play");
	});

	it('keeps saying it while songs are added', async () => {
		renderWithMarks([gone, broken], { imports: [importing()] });
		await row(/Song 0/);

		await toggle();

		expect(status()).toBe("Adding 1,200 of 3,000 · 2 songs that can't play");
	});

	it('moves no button and no place in the status line', async () => {
		renderWithMarks([gone, broken], { canUndoSort: true });
		await row(/Song 0/);
		const slots = () =>
			Array.from(document.querySelector('[data-library-status]')!.children).slice(-2);
		const before = slots();
		const classes = before.map((slot) => slot.className);
		const listElement = list();

		await toggle();

		expect(slots()).toEqual(before);
		expect(slots().map((slot) => slot.className)).toEqual(classes);
		expect(list()).toBe(listElement);
	});

	it('says that every song here can play when none has a mark', async () => {
		renderWithMarks([]);
		await row(/Song 0/);

		await toggle();

		expect(screen.getByText('Every song here can play.')).toBeInTheDocument();
		expect(status()).toBe("0 songs that can't play");
		expect(showAll()).not.toBeNull();
	});

	it('says that no such song matches a search', async () => {
		renderWithMarks([]);
		await row(/Song 0/);
		await toggle();

		await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'miles' } });
		await pause();

		expect(screen.getByText("No song that can't play matches this search.")).toBeInTheDocument();
		expect(screen.queryByText('Every song here can play.')).toBeNull();
	});

	it('looks in the open folder, with a search in it, and in the whole library when the search does', async () => {
		const { host } = renderWithMarks([gone], { folders: folderTree, startFolderId: 'pop' });
		await row(/Song 0/);

		await toggle();
		expect(host.page).toHaveBeenLastCalledWith('pop', '', 0, true);
		await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'miles' } });
		await pause();
		expect(host.page).toHaveBeenLastCalledWith('pop', 'miles', 0, true);
		await fireEvent.change(screen.getByRole('combobox'), { target: { value: 'library' } });
		await pause();
		expect(host.page).toHaveBeenLastCalledWith('all-media', 'miles', 0, true);
	});

	it('stays on in another folder', async () => {
		const { host } = renderWithMarks([gone], { folders: folderTree });
		await row(/Song 0/);
		await toggle();

		await fireEvent.click(screen.getByRole('button', { name: 'Pop' }));
		await pause();

		expect(host.page).toHaveBeenLastCalledWith('pop', '', 0, true);
		expect(showAll()).not.toBeNull();
	});

	it('clears the selection when it is turned on or off', async () => {
		renderWithMarks();
		await fireEvent.click(await row(/Song 3/));

		await toggle();

		expect(screen.queryAllByRole('button', { pressed: true })).toHaveLength(0);
		await fireEvent.click(await row(/Gone/));
		await fireEvent.click(showAll()!);
		await pause();
		expect(screen.queryAllByRole('button', { pressed: true })).toHaveLength(0);
	});

	it('selects the songs that show with "Select all", also the ones out of view', async () => {
		const { host } = renderWithMarks(marked(300));
		await row(/Song 0/);
		await toggle();

		await openMenu();
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Select all' }));
		await pause();

		expect(host.entryIds).toHaveBeenCalledExactlyOnceWith('all-media', '', 0, 300, true);
		expect(status()).toBe("300 selected · 300 songs that can't play");
	});

	it('removes the selected songs as usual', async () => {
		const { host } = renderWithMarks();
		await row(/Song 0/);
		await toggle();
		await fireEvent.click(await row(/Gone/));
		await fireEvent.click(await row(/Broken/), { ctrlKey: true });

		await fireEvent.contextMenu(await row(/Broken/));
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Remove from the library' }));
		await fireEvent.click(
			within(screen.getByRole('dialog')).getByRole('button', { name: 'Remove from the library' })
		);

		expect(host.remove).toHaveBeenCalledExactlyOnceWith('all-media', [4, 6]);
	});

	it('takes a song that lost its mark out of the list and out of the selection', async () => {
		const view = renderWithMarks();
		await row(/Song 0/);
		await toggle();
		await fireEvent.click(await row(/Gone/));
		await fireEvent.click(await row(/Broken/), { ctrlKey: true });
		expect(status()).toBe("2 selected · 2 songs that can't play");

		view.marksChange([broken]);
		await refreshList(view, 2);

		expect(shownTitles()).toEqual(['Broken']);
		expect(status()).toBe("1 selected · 1 song that can't play");
		expect(view.host.entryIds).toHaveBeenLastCalledWith('all-media', '', 0, 2 ** 32 - 1, true);
	});

	it('shows a song that gets a mark', async () => {
		const view = renderWithMarks([gone]);
		await row(/Song 0/);
		await toggle();

		view.marksChange([gone, broken]);
		await refreshList(view, 2);

		expect(shownTitles()).toEqual(['Gone', 'Broken']);
	});

	it('does not sort the songs or move them by hand, as with a search', async () => {
		const { host } = renderWithMarks();
		await row(/Song 0/);
		await toggle();
		await openMenu();
		expect(screen.getByRole('menuitem', { name: 'Sort all' })).toBeDisabled();
		await fireEvent.keyDown(screen.getByRole('menuitem', { name: 'Select all' }), {
			key: 'Escape'
		});

		await fireEvent.click(await row(/Gone/));
		await fireEvent.keyDown(await row(/Gone/), { key: 'ArrowDown', altKey: true });
		const pointer = dragBy('[data-song-row]');
		pointer.start(onRow(0));
		pointer.move(onRow(2));
		await pause();
		expect(dropLine()).toBeNull();
		pointer.end(onRow(2));
		await pause();

		expect(host.moveByKeys).not.toHaveBeenCalled();
		expect(host.move).not.toHaveBeenCalled();
		expect(host.dragSongs).toHaveBeenCalledExactlyOnceWith('all-media', [4]);
	});

	const dialog = () => screen.getByRole('dialog');
	const confirm = (name: string) => fireEvent.click(within(dialog()).getByRole('button', { name }));
	const selected = () => screen.queryAllByRole('button', { pressed: true });

	it('keeps the songs of an open menu when they lose their mark, until it is closed', async () => {
		const view = renderWithMarks();
		await row(/Song 0/);
		await toggle();
		await fireEvent.contextMenu(await row(/Gone/));

		view.marksChange([broken]);
		await refreshList(view, 2);
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Remove from the library' }));

		expect(dialog()).toHaveTextContent('Remove 1 song from the library?');
		await confirm('Remove from the library');
		expect(view.host.remove).toHaveBeenCalledExactlyOnceWith('all-media', [4]);
	});

	it('takes them out of the selection once the menu is closed', async () => {
		const view = renderWithMarks();
		await row(/Song 0/);
		await toggle();
		await fireEvent.contextMenu(await row(/Gone/));
		view.marksChange([broken]);
		await refreshList(view, 2);
		expect(status()).toBe("1 selected · 1 song that can't play");

		await fireEvent.keyDown(screen.getByRole('menuitem', { name: 'Select all' }), {
			key: 'Escape'
		});
		await pause();

		expect(status()).toBe("1 song that can't play");
	});

	it('keeps the songs of an open question, until it is answered', async () => {
		const view = renderWithMarks();
		await row(/Song 0/);
		await toggle();
		await fireEvent.contextMenu(await row(/Broken/));
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Delete from device' }));

		view.marksChange([gone]);
		await refreshList(view, 2);

		expect(status()).toBe("1 selected · 1 song that can't play");
		await confirm('Cancel');
		await pause();
		expect(status()).toBe("1 song that can't play");
		expect(view.host.deleteFromDevice).not.toHaveBeenCalled();
	});

	it('does not remove a song that was clicked while it was about to leave the list', async () => {
		const view = renderWithMarks();
		await row(/Song 0/);
		await toggle();
		await fireEvent.click(await row(/Broken/));

		view.marksChange([broken]);
		view.pageAnswers.hold();
		await refreshList(view, 2);
		// The rows of before show until the new page is there.
		await fireEvent.click(await row(/Gone/), { ctrlKey: true });
		view.pageAnswers.release();
		await pause();

		expect(shownTitles()).toEqual(['Broken']);
		expect(status()).toBe("1 selected · 1 song that can't play");
		await fireEvent.contextMenu(await row(/Broken/));
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Remove from the library' }));
		await confirm('Remove from the library');
		expect(view.host.remove).toHaveBeenCalledExactlyOnceWith('all-media', [6]);
	});

	it('does not keep a song selected by Ctrl+A while it was about to leave the list', async () => {
		const view = renderWithMarks();
		await row(/Song 0/);
		await toggle();

		view.marksChange([broken]);
		view.pageAnswers.hold();
		await refreshList(view, 2);
		await fireEvent.keyDown(window, { key: 'a', ctrlKey: true });
		await pause();
		expect(selected()).toHaveLength(2);
		view.pageAnswers.release();
		await pause();

		expect(status()).toBe("1 selected · 1 song that can't play");
	});

	it('does not keep a song selected that left while the host looked up "Select all"', async () => {
		const view = renderWithMarks(marked(300));
		await row(/Song 0/);
		await toggle();

		view.entryIdAnswers.hold();
		await fireEvent.keyDown(window, { key: 'a', ctrlKey: true });
		view.marksChange(marked(299));
		await refreshList(view, 2);
		view.entryIdAnswers.release();
		await pause();

		expect(status()).toBe("299 selected · 299 songs that can't play");
	});

	it('asks for a check of all files when it is turned on, and at no other time', async () => {
		const { host } = renderWithMarks([gone], { folders: folderTree });
		await row(/Song 0/);
		expect(host.checkAllFiles).not.toHaveBeenCalled();

		await toggle();
		expect(host.checkAllFiles).toHaveBeenCalledTimes(1);

		await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'miles' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Pop' }));
		await pause();
		await fireEvent.click(showAll()!);
		await pause();
		expect(host.checkAllFiles).toHaveBeenCalledTimes(1);

		await toggle();
		expect(host.checkAllFiles).toHaveBeenCalledTimes(2);
	});

	it('says nothing when the host refuses that check', async () => {
		renderWithMarks([gone], {
			checkAllFiles: vi.fn<LibraryHost['checkAllFiles']>(async () => {
				throw new Error('busy');
			})
		});
		await row(/Song 0/);

		await toggle();

		expect(shownTitles()).toEqual(['Gone']);
		expect(showToast).not.toHaveBeenCalled();
	});

	it('says on the line that it checks the files, and the number of songs once that is done', async () => {
		const view = renderWithMarks();
		await row(/Song 0/);
		await toggle();

		await view.rerender({ fileCheck: { done: 1200, total: 3000 } });
		expect(status()).toBe('Checking files: 1,200 of 3,000');
		await fireEvent.click(await row(/Gone/));
		expect(status()).toBe('1 selected · Checking files: 1,200 of 3,000');

		await view.rerender({ fileCheck: null });
		expect(status()).toBe("1 selected · 2 songs that can't play");
	});

	it('says that it checks the files after how far an add is', async () => {
		const view = renderWithMarks([gone], { imports: [importing()] });
		await row(/Song 0/);
		await toggle();

		await view.rerender({ fileCheck: { done: 500, total: 2000 } });

		expect(status()).toBe('Adding 1,200 of 3,000 · Checking files: 500 of 2,000');
	});

	it('says nothing of a check while all songs show', async () => {
		const view = renderWithMarks();
		await row(/Song 0/);

		await view.rerender({ fileCheck: { done: 1, total: 10 } });

		expect(status()).toBe('10 songs');
	});

	it('does not say that every song can play while it still checks', async () => {
		const view = renderWithMarks([]);
		await row(/Song 0/);
		await view.rerender({ fileCheck: { done: 0, total: 10 } });
		await toggle();

		expect(screen.queryByText('Every song here can play.')).toBeNull();
		await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'miles' } });
		await pause();
		expect(screen.queryByText("No song that can't play matches this search.")).toBeNull();

		await view.rerender({ fileCheck: null });
		expect(screen.getByText("No song that can't play matches this search.")).toBeInTheDocument();
	});

	it('has its button after the text of the line, which so keeps its place', async () => {
		renderWithMarks();
		await row(/Song 0/);
		const line = document.querySelector('[data-library-status]')!;
		const text = line.querySelector('p');
		expect(line.firstElementChild).toBe(text);

		await toggle();

		expect(line.firstElementChild).toBe(text);
		expect(text!.nextElementSibling).toBe(showAll());
	});
});
