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
	type RenderOptions
} from './library-harness';
import type { LibraryHost, LibraryItem } from './types';

const ITEM = "Show only songs that can't play";

const gone = item(3, { title: 'Gone', missing: true });
const broken = item(5, { title: 'Broken', unplayable: true });
const marked = (count: number) =>
	Array.from({ length: count }, (_, index) => item(index, { missing: true }));

/** A list of ten songs, of which the ones in `songs` have a mark. */
function renderWithMarks(songs: LibraryItem[] = [gone, broken], options: RenderOptions = {}) {
	let current = songs;
	const view = renderLibrary({
		total: 10,
		first: [],
		page: vi.fn<LibraryHost['page']>(async (_folderId, _text, offset, onlyMarked) =>
			onlyMarked ? pageAt(offset, current.length, current) : pageAt(offset, 10)
		),
		entryIds: vi.fn<LibraryHost['entryIds']>(async (_folderId, _text, offset, count, onlyMarked) =>
			(onlyMarked
				? current.map((song) => song.entryId)
				: Array.from({ length: 10 }, (_, index) => index + 1)
			).slice(offset, offset + count)
		),
		...options
	});
	return { ...view, marksChange: (next: LibraryItem[]) => (current = next) };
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
});
