import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import Library from './Library.svelte';
import type {
	Dropped,
	ImportProgress,
	ItemPage,
	LibraryHost,
	LibraryItem,
	Position,
	SkippedPath
} from './types';

const ROW_HEIGHT = 44;
const LIST_HEIGHT = 440;
const LIST_TOP = 100;
const LIST_LEFT = 10;
const LIST_WIDTH = 300;

const item = (index: number, extra: Partial<LibraryItem> = {}): LibraryItem => ({
	entryId: index + 1,
	songId: `song-${index}`,
	title: `Song ${index}`,
	path: `/music/${index}.mp3`,
	missing: false,
	...extra
});

const help = item(0, {
	title: 'Help!',
	artist: 'The Beatles',
	album: 'Help!',
	durationSec: 141
});
const soWhat = item(1, { title: 'So What', artist: 'Miles Davis' });

/** The page of a list of `total` items that starts at `offset`, with `first` as its first items. */
const pageAt = (offset: number, total: number, first: LibraryItem[] = []): ItemPage => ({
	items: Array.from({ length: Math.max(0, Math.min(200, total - offset)) }, (_, index) =>
		offset + index < first.length ? first[offset + index] : item(offset + index)
	),
	total
});

const importing = (extra: Partial<ImportProgress> = {}): ImportProgress => ({
	id: 1,
	state: 'adding',
	total: 3_000,
	done: 1_200,
	alreadyThere: 0,
	unreadable: [],
	...extra
});

type RenderOptions = {
	total?: number;
	first?: LibraryItem[];
	imports?: ImportProgress[];
	dragOver?: Position | null;
} & Partial<LibraryHost>;

function renderLibrary({
	total = 2,
	first = [help, soWhat],
	imports = [],
	dragOver = null,
	...overrides
}: RenderOptions = {}) {
	let importsListener: (imports: ImportProgress[]) => void = () => {};
	let dropListener: (dropped: Dropped) => void = () => {};
	const host = {
		pickFiles: vi.fn<LibraryHost['pickFiles']>(async () => []),
		pickFolders: vi.fn<LibraryHost['pickFolders']>(async () => []),
		page: vi.fn<LibraryHost['page']>(async (_text, offset) => pageAt(offset, total, first)),
		add: vi.fn<LibraryHost['add']>(async () => []),
		stopImport: vi.fn<LibraryHost['stopImport']>(async () => null),
		loadSong: vi.fn<LibraryHost['loadSong']>(async () => null),
		onImports: vi.fn<LibraryHost['onImports']>((listener) => {
			importsListener = listener;
			return () => {};
		}),
		onDrop: vi.fn<LibraryHost['onDrop']>((listener) => {
			dropListener = listener;
			return () => {};
		}),
		...overrides
	};
	const rendered = render(Library, { revision: 1, imports, dragOver, host });
	return {
		...rendered,
		host,
		importsChange: (next: ImportProgress[]) => importsListener(next),
		dropFiles: (dropped: Dropped) => dropListener(dropped)
	};
}

const button = (name: string) => screen.getByRole('button', { name });
const row = (title: RegExp) => screen.findByRole('button', { name: title });
const list = () => document.querySelector<HTMLElement>('[data-library-list]')!;
const dropLine = () => document.querySelector('[data-drop-line]');
const messages = () => screen.getByRole('status');

async function scrollTo(scrollTop: number) {
	list().scrollTop = scrollTop;
	await fireEvent.scroll(list());
}

/** Where the cursor is when it is over `line` of the list, as a drag reports it. */
const atLine = (line: number, scrolled = 0): Position => ({
	x: LIST_LEFT + 20,
	y: LIST_TOP + line * ROW_HEIGHT - scrolled
});

beforeEach(() => {
	const rect = (top: number, height: number, left: number, width: number) =>
		({
			top,
			bottom: top + height,
			left,
			right: left + width,
			height,
			width,
			x: left,
			y: top,
			toJSON: () => ({})
		}) as DOMRect;
	vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (
		this: HTMLElement
	) {
		return this.hasAttribute('data-library-list') ? LIST_HEIGHT : 0;
	});
	vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (
		this: HTMLElement
	) {
		return this.hasAttribute('data-library-list')
			? rect(LIST_TOP, LIST_HEIGHT, LIST_LEFT, LIST_WIDTH)
			: rect(0, 0, 0, 0);
	});
	document.elementFromPoint = vi.fn(() => list());
});

afterEach(() => {
	vi.restoreAllMocks();
});

describe('Library', () => {
	describe('the list', () => {
		it('lists the items from the top, with artist, album, length and path', async () => {
			const { host } = renderLibrary();

			const helpRow = await row(/Help!/);

			expect(host.page).toHaveBeenCalledExactlyOnceWith('', 0);
			expect(helpRow).toHaveTextContent('The Beatles · Help!');
			expect(helpRow).toHaveTextContent('2:21');
			expect(helpRow).toHaveAttribute('title', '/music/0.mp3');
			expect(await row(/So What/)).toHaveTextContent('Miles Davis');
			expect(screen.getByText('2 songs')).toBeInTheDocument();
		});

		it('says one song in the singular', async () => {
			renderLibrary({ total: 1, first: [help] });

			expect(await screen.findByText('1 song')).toBeInTheDocument();
		});

		it('only draws the rows in view and a few around them, also with 100,000 items', async () => {
			renderLibrary({ total: 100_000, first: [] });
			await screen.findByText('Song 0');

			expect(within(screen.getByRole('list')).getAllByRole('listitem').length).toBeLessThanOrEqual(
				LIST_HEIGHT / ROW_HEIGHT + 12
			);
			expect(screen.getByRole('list')).toHaveStyle({ height: `${100_000 * ROW_HEIGHT}px` });
			expect(screen.getByText('100,000 songs')).toBeInTheDocument();

			await scrollTo(60_000 * ROW_HEIGHT);

			expect(await screen.findByText('Song 60000')).toBeInTheDocument();
			expect(screen.queryByText('Song 0')).not.toBeInTheDocument();
			expect(within(screen.getByRole('list')).getAllByRole('listitem').length).toBeLessThanOrEqual(
				LIST_HEIGHT / ROW_HEIGHT + 12
			);
		});

		it('asks for the page that holds the rows when the list scrolls there, and keeps its place', async () => {
			const { host } = renderLibrary({ total: 1_000, first: [] });
			await screen.findByText('Song 0');

			await scrollTo(450 * ROW_HEIGHT);

			expect(await screen.findByText('Song 450')).toBeInTheDocument();
			expect(vi.mocked(host.page).mock.calls.map(([, offset]) => offset)).toEqual([0, 400]);
			const placed = screen.getByText('Song 450').closest('li')!;
			expect(placed).toHaveStyle({ top: `${450 * ROW_HEIGHT}px` });
			expect(placed).toHaveAttribute('aria-posinset', '451');
			expect(placed).toHaveAttribute('aria-setsize', '1000');
		});

		it('shows an empty row until the page of the row is there', async () => {
			let answer: (page: ItemPage) => void = () => {};
			const { host } = renderLibrary({
				total: 1_000,
				first: [],
				page: vi.fn<LibraryHost['page']>((_text, offset) =>
					offset === 0
						? Promise.resolve(pageAt(0, 1_000))
						: new Promise((resolve) => (answer = resolve))
				)
			});
			await screen.findByText('Song 0');

			await scrollTo(450 * ROW_HEIGHT);

			await vi.waitFor(() => expect(host.page).toHaveBeenCalledTimes(2));
			const rows = within(screen.getByRole('list')).getAllByRole('listitem');
			expect(rows.length).toBeGreaterThan(5);
			expect(within(rows[5]).queryByRole('button')).not.toBeInTheDocument();
			answer(pageAt(400, 1_000));
			expect(await screen.findByText('Song 450')).toBeInTheDocument();
		});

		it('greys an item out when its file is missing, and says why', async () => {
			renderLibrary({ first: [item(0, { title: 'Gone', missing: true }), soWhat] });

			const gone = await row(/Gone/);

			expect(
				within(gone).getByRole('img', { name: "This file can't be found or read." })
			).toBeInTheDocument();
			expect(gone).toHaveAttribute(
				'title',
				expect.stringContaining("This file can't be found or read.")
			);
			expect(gone).toHaveAttribute('title', expect.stringContaining('/music/0.mp3'));
			expect(gone.querySelector('.opacity-50')).not.toBeNull();
			expect(within(await row(/So What/)).queryByRole('img')).not.toBeInTheDocument();
		});

		it('lists again when the songs of the library changed, and not on every render', async () => {
			const { host, rerender } = renderLibrary();
			await row(/Help!/);

			await rerender({ imports: [importing()] });
			expect(host.page).toHaveBeenCalledTimes(1);

			await rerender({ revision: 2 });
			await vi.waitFor(() => expect(host.page).toHaveBeenCalledTimes(2));
			expect(await row(/Help!/)).toBeInTheDocument();
		});

		it('says when the songs did not load, and keeps what it has', async () => {
			vi.spyOn(console, 'warn').mockImplementation(() => {});
			const page = vi
				.fn<LibraryHost['page']>()
				.mockResolvedValueOnce(pageAt(0, 1_000, [help]))
				.mockRejectedValue({ kind: 'db', message: 'disk error' });
			renderLibrary({ page });
			await row(/Help!/);

			await scrollTo(300 * ROW_HEIGHT);

			await vi.waitFor(() => expect(messages()).toHaveTextContent("The songs didn't load."));
			await scrollTo(0);
			expect(await row(/Help!/)).toBeInTheDocument();
		});
	});

	describe('search', () => {
		it('lists the items that match while the user types, from the top', async () => {
			const page = vi.fn<LibraryHost['page']>(async (text, offset) =>
				text === 'miles' ? pageAt(offset, 1, [soWhat]) : pageAt(offset, 1_000, [help, soWhat])
			);
			renderLibrary({ page });
			await row(/Help!/);
			await scrollTo(50 * ROW_HEIGHT);

			await fireEvent.input(screen.getByRole('searchbox', { name: 'Search songs' }), {
				target: { value: 'miles' }
			});

			await vi.waitFor(() =>
				expect(screen.queryByRole('button', { name: /Help!/ })).not.toBeInTheDocument()
			);
			expect(page).toHaveBeenLastCalledWith('miles', 0);
			expect(list().scrollTop).toBe(0);
			expect(screen.getByText('1 song')).toBeInTheDocument();
			expect(await row(/So What/)).toBeInTheDocument();
		});

		it('asks one search at a time, and only for the text it ends with', async () => {
			const answers: (() => void)[] = [];
			const page = vi.fn<LibraryHost['page']>((text, offset) =>
				text === ''
					? Promise.resolve(pageAt(offset, 2, [help, soWhat]))
					: new Promise((resolve) => answers.push(() => resolve(pageAt(offset, 1, [soWhat]))))
			);
			renderLibrary({ page });
			await row(/Help!/);
			const searchbox = screen.getByRole('searchbox');

			await fireEvent.input(searchbox, { target: { value: 'mi' } });
			await fireEvent.input(searchbox, { target: { value: 'mil' } });
			await fireEvent.input(searchbox, { target: { value: 'miles' } });

			expect(page).toHaveBeenCalledTimes(2);
			answers[0]();
			await vi.waitFor(() => expect(page).toHaveBeenCalledTimes(3));
			expect(page).toHaveBeenLastCalledWith('miles', 0);
		});

		it('says that nothing matches', async () => {
			const page = vi.fn<LibraryHost['page']>(async (text, offset) =>
				text === '' ? pageAt(offset, 2, [help, soWhat]) : pageAt(offset, 0)
			);
			renderLibrary({ page });
			await row(/Help!/);

			await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'nope' } });

			expect(await screen.findByText('No songs match this search.')).toBeInTheDocument();
		});
	});

	describe('an empty library', () => {
		it('says there are no songs, and how to add some', async () => {
			renderLibrary({ total: 0, first: [] });

			expect(await screen.findByText('No songs yet')).toBeInTheDocument();
			expect(
				screen.getByText('Add files or a folder with music to fill the library, or drop them here.')
			).toBeInTheDocument();
		});

		it('says that the songs show up as they are added while an add runs', async () => {
			renderLibrary({ total: 0, first: [], imports: [importing({ done: 0 })] });

			expect(
				await screen.findByText('The songs show up here as they are added.')
			).toBeInTheDocument();
		});
	});

	describe('adding by button', () => {
		it('adds the files the user picks at the bottom', async () => {
			const { host } = renderLibrary({
				pickFiles: vi.fn<LibraryHost['pickFiles']>(async () => ['/music/a.mp3', '/music/b.mp3'])
			});

			await fireEvent.click(button('Add files'));

			await vi.waitFor(() =>
				expect(host.add).toHaveBeenCalledExactlyOnceWith(['/music/a.mp3', '/music/b.mp3'], null)
			);
			expect(host.pickFolders).not.toHaveBeenCalled();
		});

		it('adds the folders the user picks together, at the bottom', async () => {
			const { host } = renderLibrary({
				pickFolders: vi.fn<LibraryHost['pickFolders']>(async () => ['/music/a', '/music/b'])
			});

			await fireEvent.click(button('Add a folder'));

			await vi.waitFor(() =>
				expect(host.add).toHaveBeenCalledExactlyOnceWith(['/music/a', '/music/b'], null)
			);
		});

		it('opens one picker at a time, and adds nothing when the user cancels', async () => {
			let closePicker: (paths: string[]) => void = () => {};
			const { host } = renderLibrary({
				pickFolders: vi.fn<LibraryHost['pickFolders']>(
					() => new Promise((resolve) => (closePicker = resolve))
				)
			});

			await fireEvent.click(button('Add a folder'));
			expect(button('Add a folder')).toBeDisabled();
			expect(button('Add files')).toBeDisabled();

			closePicker([]);
			await vi.waitFor(() => expect(button('Add a folder')).toBeEnabled());
			expect(host.add).not.toHaveBeenCalled();
		});

		it('says when the picker does not open', async () => {
			vi.spyOn(console, 'warn').mockImplementation(() => {});
			renderLibrary({
				pickFiles: vi.fn<LibraryHost['pickFiles']>().mockRejectedValue('no portal')
			});

			await fireEvent.click(button('Add files'));

			await vi.waitFor(() => expect(messages()).toHaveTextContent("The file picker didn't open."));
			expect(button('Add files')).toBeEnabled();
		});

		it.each([
			[
				{ kind: 'pathsRefused', paths: [{ path: '/music/a', reason: 'notFound' }] },
				'There is nothing at /music/a.'
			],
			[
				{ kind: 'pathsRefused', paths: [{ path: '/music/a', reason: 'notHandedOver' }] },
				"/music/a wasn't picked or dropped, so it isn't added."
			],
			[
				{ kind: 'pathsRefused', paths: [{ path: '/music/a', reason: 'unreadable' }] },
				"/music/a can't be read."
			],
			[
				{ kind: 'pathsRefused', paths: [{ path: 'D:\\a', reason: 'networkPath' }] },
				'D:\\a is on the network.'
			],
			[{ kind: 'busy' }, 'Try again in a moment.'],
			[{ kind: 'db', message: 'disk error' }, "Couldn't add what you picked."]
		])('says why nothing was added: %j', async (refusal, expected) => {
			renderLibrary({
				pickFolders: vi.fn<LibraryHost['pickFolders']>(async () => ['/music/a']),
				add: vi.fn<LibraryHost['add']>().mockRejectedValue(refusal)
			});

			await fireEvent.click(button('Add a folder'));

			await vi.waitFor(() => expect(messages()).toHaveTextContent(expected));
		});

		it('names each path that was left out when the rest was added, and says why', async () => {
			const add = vi.fn<LibraryHost['add']>().mockResolvedValue([
				{ path: '/music/a', reason: 'unreadable' },
				{ path: '/music/c', reason: 'notFound' }
			]);
			renderLibrary({
				pickFolders: vi.fn<LibraryHost['pickFolders']>(async () => [
					'/music/a',
					'/music/b',
					'/music/c'
				]),
				add
			});

			await fireEvent.click(button('Add a folder'));

			await vi.waitFor(() => expect(messages()).toHaveTextContent("/music/a can't be read."));
			expect(add).toHaveBeenCalledExactlyOnceWith(['/music/a', '/music/b', '/music/c'], null);
			expect(messages()).toHaveTextContent('There is nothing at /music/c.');
			expect(messages()).not.toHaveTextContent('/music/b');
			expect(messages().querySelectorAll('.text-danger-300')).toHaveLength(2);
		});

		it('says nothing when every path was added', async () => {
			renderLibrary({ pickFolders: vi.fn<LibraryHost['pickFolders']>(async () => ['/music/a']) });

			await fireEvent.click(button('Add a folder'));

			await vi.waitFor(() =>
				expect(screen.getByRole('button', { name: 'Add a folder' })).toBeEnabled()
			);
			expect(messages()).toHaveTextContent(/^\s*$/);
		});

		it('says why for every path that was refused, until it is dismissed or the user adds again', async () => {
			const add = vi.fn<LibraryHost['add']>().mockRejectedValueOnce({
				kind: 'pathsRefused',
				paths: [
					{ path: '/a', reason: 'unreadable' },
					{ path: '/c', reason: 'notFound' }
				]
			});
			renderLibrary({
				pickFolders: vi.fn<LibraryHost['pickFolders']>(async () => ['/a', '/b', '/c']),
				add
			});

			await fireEvent.click(button('Add a folder'));

			await vi.waitFor(() => expect(messages()).toHaveTextContent("/a can't be read."));
			expect(messages()).toHaveTextContent('There is nothing at /c.');
			expect(messages()).not.toHaveTextContent('/b');

			await fireEvent.click(button('Dismiss'));
			expect(messages()).toHaveTextContent(/^\s*$/);

			add.mockRejectedValueOnce({ kind: 'busy' });
			await fireEvent.click(button('Add a folder'));
			await vi.waitFor(() => expect(messages()).toHaveTextContent('Try again in a moment.'));
			add.mockResolvedValueOnce([]);
			await fireEvent.click(button('Add a folder'));
			await vi.waitFor(() => expect(messages()).toHaveTextContent(/^\s*$/));
		});
	});

	describe('adding by dropping files', () => {
		it('shows the line between two rows, in the upper or lower half of the row under the cursor', async () => {
			renderLibrary({ total: 10, first: [], dragOver: atLine(3) });
			await screen.findByText('Song 0');

			expect(dropLine()).toHaveStyle({ top: `${3 * ROW_HEIGHT}px` });
		});

		it('moves the line with the cursor, also when the list is scrolled', async () => {
			const view = renderLibrary({ total: 1_000, first: [], dragOver: atLine(3) });
			await screen.findByText('Song 0');
			await scrollTo(100 * ROW_HEIGHT);
			await screen.findByText('Song 100');

			await view.rerender({ dragOver: atLine(103, 100 * ROW_HEIGHT) });
			expect(dropLine()).toHaveStyle({ top: `${103 * ROW_HEIGHT}px` });
		});

		it('shows the line at the bottom below the last row', async () => {
			renderLibrary({ total: 3, first: [], dragOver: atLine(8) });
			await screen.findByText('Song 0');

			expect(dropLine()).toHaveStyle({ top: `${3 * ROW_HEIGHT}px` });
		});

		it('shows the line at the top of an empty list', async () => {
			renderLibrary({ total: 0, first: [], dragOver: atLine(2) });
			await screen.findByText('No songs yet');

			expect(dropLine()).toHaveStyle({ top: '0px' });
		});

		it('has no line while there is search text, and outlines the list instead', async () => {
			const view = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');
			await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'song' } });

			await view.rerender({ dragOver: atLine(3) });

			expect(dropLine()).toBeNull();
			expect(list()).toHaveClass('ring-2');
		});

		it('outlines the list when the files are over the rest of the window', async () => {
			const view = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');
			expect(list()).not.toHaveClass('ring-2');

			await view.rerender({ dragOver: { x: LIST_LEFT + 20, y: LIST_TOP - 30 } });

			expect(dropLine()).toBeNull();
			expect(list()).toHaveClass('ring-2');
		});

		it('shows nothing while the files are over another window', async () => {
			renderLibrary({ total: 10, first: [], dragOver: atLine(3) });
			await screen.findByText('Song 0');
			document.elementFromPoint = vi.fn(() => document.body);

			const view = renderLibrary({ total: 10, first: [], dragOver: atLine(4) });
			await vi.waitFor(() => expect(view.container.querySelector('[data-drop-line]')).toBeNull());
			expect(view.container.querySelector('[data-library-list]')).not.toHaveClass('ring-2');
		});

		it('adds the files at the line above the item under it', async () => {
			const { host, dropFiles } = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');

			dropFiles({ paths: ['/music/a.mp3', '/music/b.mp3'], ...atLine(3) });

			expect(host.add).toHaveBeenCalledExactlyOnceWith(['/music/a.mp3', '/music/b.mp3'], 4);
		});

		it('adds at the bottom when the files are dropped below the last row', async () => {
			const { host, dropFiles } = renderLibrary({ total: 3, first: [] });
			await screen.findByText('Song 0');

			dropFiles({ paths: ['/music/a.mp3'], ...atLine(8) });

			expect(host.add).toHaveBeenCalledExactlyOnceWith(['/music/a.mp3'], null);
		});

		it('adds at the bottom when the files are dropped elsewhere in the window, or while there is search text', async () => {
			const { host, dropFiles } = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');

			dropFiles({ paths: ['/music/a.mp3'], x: LIST_LEFT + 20, y: LIST_TOP - 30 });
			expect(host.add).toHaveBeenLastCalledWith(['/music/a.mp3'], null);

			await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'song' } });
			dropFiles({ paths: ['/music/b.mp3'], ...atLine(3) });
			expect(host.add).toHaveBeenLastCalledWith(['/music/b.mp3'], null);
		});

		it('adds nothing when the files are dropped on another window', async () => {
			const { host, dropFiles } = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');
			document.elementFromPoint = vi.fn(() => document.body);

			dropFiles({ paths: ['/music/a.mp3'], ...atLine(3) });

			expect(host.add).not.toHaveBeenCalled();
		});

		it('says why a drop was refused', async () => {
			const { dropFiles } = renderLibrary({
				total: 10,
				first: [],
				add: vi.fn<LibraryHost['add']>().mockRejectedValue({ kind: 'busy' })
			});
			await screen.findByText('Song 0');

			dropFiles({ paths: ['/music/a.mp3'], ...atLine(3) });

			await vi.waitFor(() => expect(messages()).toHaveTextContent('Try again in a moment.'));
		});

		it('scrolls the list while the files are near its top or bottom edge, and the line follows', async () => {
			vi.useFakeTimers();
			try {
				const view = renderLibrary({ total: 1_000, first: [] });
				await vi.advanceTimersByTimeAsync(0);
				await scrollTo(100 * ROW_HEIGHT);

				await view.rerender({ dragOver: { x: LIST_LEFT + 20, y: LIST_TOP + LIST_HEIGHT - 4 } });
				await vi.advanceTimersByTimeAsync(100);
				expect(list().scrollTop).toBeGreaterThan(100 * ROW_HEIGHT);

				await view.rerender({ dragOver: { x: LIST_LEFT + 20, y: LIST_TOP + 4 } });
				const scrolled = list().scrollTop;
				await vi.advanceTimersByTimeAsync(100);
				expect(list().scrollTop).toBeLessThan(scrolled);

				await view.rerender({ dragOver: atLine(5) });
				const resting = list().scrollTop;
				await vi.advanceTimersByTimeAsync(100);
				expect(list().scrollTop).toBe(resting);
			} finally {
				vi.useRealTimers();
			}
		});
	});

	describe('an add that runs', () => {
		it('shows how far it is, with "Stop"', async () => {
			renderLibrary({ imports: [importing()] });

			expect(await screen.findByText('Adding 1,200 of 3,000')).toBeInTheDocument();
			expect(button('Stop')).toBeEnabled();
		});

		it('shows that it looks for songs before it has counted them', async () => {
			renderLibrary({ imports: [importing({ total: null, done: 0 })] });

			expect(await screen.findByText('Looking for songs')).toBeInTheDocument();
		});

		it('shows the one that runs, and how many wait', async () => {
			renderLibrary({
				imports: [
					importing({ id: 1, state: 'waiting', total: null, done: 0 }),
					importing({ id: 2 }),
					importing({ id: 3, state: 'waiting', total: null, done: 0 })
				]
			});

			expect(await screen.findByText('Adding 1,200 of 3,000 · 2 more waiting')).toBeInTheDocument();
		});

		it('stops the add that shows when "Stop" is clicked, and says nothing about it afterwards', async () => {
			const { host, importsChange } = renderLibrary({ imports: [importing({ id: 7 })] });
			importsChange([importing({ id: 7, alreadyThere: 5 })]);

			await fireEvent.click(button('Stop'));

			expect(host.stopImport).toHaveBeenCalledExactlyOnceWith(7);
			importsChange([]);
			expect(messages()).toHaveTextContent(/^\s*$/);
		});

		it('says it can try again when "Stop" finds the database full, and says so of the add that ends then', async () => {
			const { host, importsChange } = renderLibrary({
				imports: [importing({ id: 7 })],
				stopImport: vi.fn<LibraryHost['stopImport']>().mockRejectedValue({ kind: 'busy' })
			});
			importsChange([importing({ id: 7, alreadyThere: 2 })]);

			await fireEvent.click(button('Stop'));

			await vi.waitFor(() => expect(messages()).toHaveTextContent('Try again in a moment.'));
			expect(host.stopImport).toHaveBeenCalledTimes(1);
			importsChange([]);
			await vi.waitFor(() =>
				expect(messages()).toHaveTextContent('2 of the 3,000 songs were already')
			);
		});

		it('says that the disk is not there, and ends the wait with "Stop"', async () => {
			const { host } = renderLibrary({
				imports: [importing({ id: 4, state: 'diskMissing', done: 0 })]
			});

			expect(messages()).toHaveTextContent(
				"The disk with these files isn't there. Streamline tries again at the next start."
			);
			await fireEvent.click(button('Stop'));
			expect(host.stopImport).toHaveBeenCalledExactlyOnceWith(4);
		});

		it('says when it stopped on an error', async () => {
			renderLibrary({ imports: [importing({ state: 'failed' })] });

			expect(messages()).toHaveTextContent(
				'Adding stopped on an error. Streamline tries again at the next start.'
			);
		});

		it('says how many of the songs were in the list already, when it is done', async () => {
			const { importsChange } = renderLibrary({ imports: [importing()] });
			importsChange([importing({ alreadyThere: 1 })]);

			importsChange([]);

			await vi.waitFor(() =>
				expect(messages()).toHaveTextContent(
					'1 of the 3,000 songs was already in the list. It stays where it is.'
				)
			);
			importsChange([importing({ id: 2, total: 5, alreadyThere: 3 })]);
			importsChange([]);
			await vi.waitFor(() =>
				expect(messages()).toHaveTextContent(
					'3 of the 5 songs were already in the list. They stay where they are.'
				)
			);
		});

		it('says that all of the songs were in the list already, when every one was', async () => {
			const { importsChange } = renderLibrary({ imports: [importing()] });
			importsChange([importing({ id: 2, total: 2, done: 2, alreadyThere: 2 })]);

			importsChange([]);

			await vi.waitFor(() =>
				expect(messages()).toHaveTextContent(
					'These 2 songs were already in the list. They stay where they are.'
				)
			);
			expect(messages()).not.toHaveTextContent('of the');
			importsChange([importing({ id: 3, total: 1, done: 1, alreadyThere: 1 })]);
			importsChange([]);
			await vi.waitFor(() =>
				expect(messages()).toHaveTextContent(
					'This song was already in the list. It stays where it is.'
				)
			);
			importsChange([importing({ id: 4, total: 1_200, done: 1_200, alreadyThere: 1_200 })]);
			importsChange([]);
			await vi.waitFor(() =>
				expect(messages()).toHaveTextContent(
					'These 1,200 songs were already in the list. They stay where they are.'
				)
			);
		});

		it('says nothing when none of the songs were there already', async () => {
			const { importsChange } = renderLibrary({ imports: [importing()] });
			importsChange([importing()]);

			importsChange([]);

			expect(messages()).toHaveTextContent(/^\s*$/);
		});

		it('says when there are no songs in what was added', async () => {
			const { importsChange } = renderLibrary({ imports: [importing({ total: 0, done: 0 })] });
			importsChange([importing({ total: 0, done: 0 })]);

			importsChange([]);

			await vi.waitFor(() =>
				expect(messages()).toHaveTextContent('There are no songs in what you added.')
			);
		});
	});

	describe('a double-click on an item', () => {
		it('loads it into the deck', async () => {
			const { host } = renderLibrary();

			await fireEvent.dblClick(await row(/So What/));

			expect(host.loadSong).toHaveBeenCalledExactlyOnceWith('song-1');
			expect(messages()).toHaveTextContent(/^\s*$/);
		});

		it('loads it on Enter too', async () => {
			const { host } = renderLibrary();

			await fireEvent.keyDown(await row(/So What/), { key: 'Enter' });

			expect(host.loadSong).toHaveBeenCalledExactlyOnceWith('song-1');
		});

		it.each([
			[
				{ kind: 'playing' },
				"The deck is playing, so it won't load another song. Pause the song or fade it out first."
			],
			[{ kind: 'noEngine' }, "There is no audio engine, so the deck can't load a song."],
			[{ kind: 'unknownSong' }, 'So What is no longer in the library.'],
			[{ kind: 'db', message: 'disk error' }, "Couldn't load So What."]
		])('says why the deck refused it: %j', async (refusal, expected) => {
			renderLibrary({ loadSong: vi.fn<LibraryHost['loadSong']>().mockRejectedValue(refusal) });

			await fireEvent.dblClick(await row(/So What/));

			await vi.waitFor(() => expect(messages()).toHaveTextContent(expected));
		});

		it('takes the refusal away with the next load, or when it is dismissed', async () => {
			const loadSong = vi
				.fn<LibraryHost['loadSong']>()
				.mockRejectedValueOnce({ kind: 'playing' })
				.mockResolvedValueOnce(null)
				.mockRejectedValueOnce({ kind: 'playing' });
			renderLibrary({ loadSong });
			const songRow = await row(/So What/);
			await fireEvent.dblClick(songRow);
			await vi.waitFor(() => expect(messages()).not.toHaveTextContent(/^\s*$/));

			await fireEvent.dblClick(songRow);
			await vi.waitFor(() => expect(messages()).toHaveTextContent(/^\s*$/));

			await fireEvent.dblClick(songRow);
			await vi.waitFor(() => expect(messages()).not.toHaveTextContent(/^\s*$/));
			await fireEvent.click(button('Dismiss'));
			expect(messages()).toHaveTextContent(/^\s*$/);
		});
	});

	describe('what an add says when it leaves paths out and its songs end up in the list', () => {
		const gone: SkippedPath = { path: '/music/gone', reason: 'notFound' };
		const unreadable: SkippedPath = { path: '/music/gone', reason: 'unreadable' };

		/** Starts an add whose answer from the host comes when `answer` is called. */
		async function startAdd(progress: Partial<ImportProgress>) {
			let answer: (skipped: SkippedPath[]) => void = () => {};
			const view = renderLibrary({
				pickFiles: vi.fn<LibraryHost['pickFiles']>(async () => ['/music/gone', '/music/a.mp3']),
				add: vi.fn<LibraryHost['add']>(() => new Promise((resolve) => (answer = resolve)))
			});
			await fireEvent.click(button('Add files'));
			await vi.waitFor(() => expect(view.host.add).toHaveBeenCalled());
			view.importsChange([importing({ id: 2, ...progress })]);
			return {
				answer: (skipped: SkippedPath[]) => answer(skipped),
				finish: () => view.importsChange([])
			};
		}

		const orders = [
			['the answer of the host', 'the end of the add'],
			['the end of the add', 'the answer of the host']
		];

		it.each(orders)(
			'shows both the path that was left out and the note that the song was there already, %s first and then %s',
			async (first) => {
				const { answer, finish } = await startAdd({ total: 1, done: 1, alreadyThere: 1 });

				if (first === 'the end of the add') {
					finish();
					await tick();
					answer([gone]);
				} else {
					answer([gone]);
					await tick();
					finish();
				}

				await vi.waitFor(() => {
					expect(messages()).toHaveTextContent('There is nothing at /music/gone.');
					expect(messages()).toHaveTextContent('This song was already in the list.');
				});
			}
		);

		it.each(orders)(
			'shows both the path that could not be read and that there were no songs, %s first and then %s',
			async (first) => {
				const { answer, finish } = await startAdd({ total: 0, done: 0 });

				if (first === 'the end of the add') {
					finish();
					await tick();
					answer([unreadable]);
				} else {
					answer([unreadable]);
					await tick();
					finish();
				}

				await vi.waitFor(() => {
					expect(messages()).toHaveTextContent("/music/gone can't be read.");
					expect(messages()).toHaveTextContent('There are no songs in what you added.');
				});
			}
		);

		it('closes the note after 8 seconds and the path that was left out after 15, each on its own', async () => {
			vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
			try {
				const { answer, finish } = await startAdd({ total: 1, done: 1, alreadyThere: 1 });
				finish();
				answer([gone]);
				await vi.advanceTimersByTimeAsync(0);
				expect(messages()).toHaveTextContent('There is nothing at /music/gone.');
				expect(messages()).toHaveTextContent('This song was already in the list.');

				await vi.advanceTimersByTimeAsync(8_000);
				expect(messages()).not.toHaveTextContent('This song was already');
				expect(messages()).toHaveTextContent('There is nothing at /music/gone.');
				await vi.advanceTimersByTimeAsync(7_000);

				expect(messages()).toHaveTextContent(/^\s*$/);
			} finally {
				vi.useRealTimers();
			}
		});
	});

	describe('the folders under an added folder that could not be read', () => {
		it('names each of them as soon as the add says so, and the note about the songs at its end', async () => {
			const { importsChange } = renderLibrary({ imports: [importing({ id: 2, total: null })] });

			importsChange([importing({ id: 2, total: 1, done: 0, alreadyThere: 1 })]);
			expect(messages()).toHaveTextContent(/^\s*$/);
			importsChange([
				importing({
					id: 2,
					total: 1,
					done: 0,
					alreadyThere: 1,
					unreadable: ['/music/locked', '/music/other/locked']
				})
			]);

			await vi.waitFor(() => {
				expect(messages()).toHaveTextContent("/music/locked can't be read.");
				expect(messages()).toHaveTextContent("/music/other/locked can't be read.");
			});
			importsChange([]);
			await vi.waitFor(() => {
				expect(messages()).toHaveTextContent("/music/locked can't be read.");
				expect(messages()).toHaveTextContent('This song was already in the list.');
			});
		});

		it('names them once, however often the add changes after that', async () => {
			const { importsChange } = renderLibrary();
			const unreadable = ['/music/locked'];

			importsChange([importing({ id: 2, unreadable })]);
			importsChange([importing({ id: 2, done: 600, unreadable })]);
			importsChange([importing({ id: 2, done: 900, unreadable })]);

			await vi.waitFor(() => expect(messages()).toHaveTextContent("/music/locked can't be read."));
			expect(messages().querySelectorAll('p')).toHaveLength(1);
		});
	});

	describe('messages that close by themselves', () => {
		beforeEach(() => {
			vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
		});

		afterEach(() => {
			vi.useRealTimers();
		});

		const settle = () => vi.advanceTimersByTimeAsync(0);

		it('closes what the deck said after 15 seconds, and leaves the box and its dismiss slot where they are', async () => {
			renderLibrary({
				loadSong: vi.fn<LibraryHost['loadSong']>().mockRejectedValue({ kind: 'playing' })
			});
			await settle();
			const box = messages();

			await fireEvent.dblClick(await row(/So What/));
			await settle();
			expect(messages()).toHaveTextContent('The deck is playing');

			await vi.advanceTimersByTimeAsync(14_999);
			expect(messages()).toHaveTextContent('The deck is playing');
			await vi.advanceTimersByTimeAsync(1);

			expect(messages()).toHaveTextContent(/^\s*$/);
			expect(messages()).toBe(box);
			expect(screen.queryByRole('button', { name: 'Dismiss' })).not.toBeInTheDocument();
		});

		it('closes the note that songs were in the list already after 8 seconds', async () => {
			const { importsChange } = renderLibrary({ imports: [importing()] });
			await settle();
			importsChange([importing({ id: 2, total: 2, done: 2, alreadyThere: 2 })]);
			importsChange([]);
			await settle();
			expect(messages()).toHaveTextContent('These 2 songs were already in the list.');

			await vi.advanceTimersByTimeAsync(7_999);
			expect(messages()).toHaveTextContent('These 2 songs');
			await vi.advanceTimersByTimeAsync(1);

			expect(messages()).toHaveTextContent(/^\s*$/);
		});

		it('keeps a problem that lasts for as long as its cause does', async () => {
			renderLibrary({ imports: [importing({ state: 'diskMissing', done: 0 })] });
			await settle();

			await vi.advanceTimersByTimeAsync(24 * 60 * 60 * 1000);

			expect(messages()).toHaveTextContent("The disk with these files isn't there.");
		});
	});

	describe('nothing jumps', () => {
		const structure = () => ({
			toolbar: screen.getByRole('searchbox').parentElement,
			list: list(),
			messages: messages(),
			status: document.querySelector('[data-library-status]')
		});

		it('keeps the places of the search box, the buttons and the list when a message, a progress line and "Stop" come and go', async () => {
			const view = renderLibrary({
				imports: [],
				loadSong: vi.fn<LibraryHost['loadSong']>().mockRejectedValue({ kind: 'playing' })
			});
			await row(/So What/);
			const before = structure();
			const classesBefore = Object.values(before).map((element) => element?.className);
			const rowBefore = screen.getByText('So What').closest('li')!;

			await fireEvent.dblClick(await row(/So What/));
			await vi.waitFor(() => expect(messages()).not.toHaveTextContent(/^\s*$/));
			await view.rerender({ imports: [importing({ state: 'diskMissing' })] });
			expect(button('Stop')).toBeInTheDocument();

			const after = structure();
			expect(Object.values(after)).toEqual(Object.values(before));
			expect(Object.values(after).map((element) => element?.className)).toEqual(classesBefore);
			expect(screen.getByText('So What').closest('li')).toBe(rowBefore);
			expect(screen.getByText('So What').closest('li')).toHaveStyle({ top: `${ROW_HEIGHT}px` });
		});

		it('lets only the list shrink, down to nothing, so a small window keeps the search, the buttons and the status row in view', async () => {
			renderLibrary({ imports: [importing()] });
			await row(/Help!/);

			const sizes = (element: Element | null) =>
				(element?.className ?? '').split(' ').filter((name) => /^(min-h-|shrink)/.test(name));

			expect(sizes(list())).toEqual(['min-h-0']);
			expect(list()).toHaveClass('flex-1');
			for (const fixed of [
				screen.getByRole('searchbox').parentElement,
				messages().parentElement,
				document.querySelector('[data-library-status]')
			]) {
				expect(sizes(fixed)).toEqual(['shrink-0']);
			}
		});

		it('keeps a long message in a box of its own that scrolls', async () => {
			renderLibrary({
				loadSong: vi.fn<LibraryHost['loadSong']>().mockRejectedValue({ kind: 'playing' })
			});

			await fireEvent.dblClick(await row(/So What/));
			await vi.waitFor(() => expect(messages()).not.toHaveTextContent(/^\s*$/));

			expect(messages()).toHaveClass('overflow-y-auto', 'h-8');
		});
	});
});
