import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import Library from './Library.svelte';
import type { Folder, LibraryHost, Song, SongPage } from './types';

const song = (title: string, extra: Partial<Song> = {}): Song => ({
	id: `id-${title}`,
	title,
	artist: null,
	album: null,
	durationSec: null,
	path: `/music/${title}.mp3`,
	...extra
});

const help = song('Help!', { artist: 'The Beatles', album: 'Help!', durationSec: 141 });
const soWhat = song('So What', { artist: 'Miles Davis' });
const music: Folder = { path: '/home/dj/music', scan: null };

const pageOf = (...songs: Song[]): SongPage => ({ songs, total: songs.length });

function renderLibrary({
	folders = [music],
	page = pageOf(help, soWhat),
	...overrides
}: { folders?: Folder[]; page?: SongPage } & Partial<LibraryHost> = {}) {
	const host = {
		pickFolders: vi.fn<LibraryHost['pickFolders']>(async () => []),
		addFolder: vi.fn<LibraryHost['addFolder']>(async () => null),
		removeFolder: vi.fn<LibraryHost['removeFolder']>(async () => null),
		scanFolder: vi.fn<LibraryHost['scanFolder']>(async () => null),
		search: vi.fn<LibraryHost['search']>(async () => page),
		loadSong: vi.fn<LibraryHost['loadSong']>(async () => null),
		...overrides
	};
	const rendered = render(Library, { folders, revision: 1, host });
	return { ...rendered, host };
}

const button = (name: string) => screen.getByRole('button', { name });
const row = (title: RegExp) => screen.findByRole('button', { name: title });

describe('Library', () => {
	afterEach(() => {
		vi.restoreAllMocks();
	});

	describe('the songs', () => {
		it('lists every song at the start, with its artist, album, length and path', async () => {
			const { host } = renderLibrary();

			const helpRow = await row(/Help!/);

			expect(host.search).toHaveBeenCalledExactlyOnceWith('');
			expect(helpRow).toHaveTextContent('The Beatles · Help!');
			expect(helpRow).toHaveTextContent('2:21');
			expect(helpRow).toHaveAttribute('title', '/music/Help!.mp3');
			expect(await row(/So What/)).toHaveTextContent('Miles Davis');
			expect(screen.getByRole('status')).toHaveTextContent('2 songs');
		});

		it('searches while the user types', async () => {
			const search = vi.fn<LibraryHost['search']>(async (text) =>
				text === 'miles' ? pageOf(soWhat) : pageOf(help, soWhat)
			);
			renderLibrary({ search });
			await row(/Help!/);

			await fireEvent.input(screen.getByRole('searchbox', { name: 'Search songs' }), {
				target: { value: 'miles' }
			});

			await vi.waitFor(() =>
				expect(screen.queryByRole('button', { name: /Help!/ })).not.toBeInTheDocument()
			);
			expect(search).toHaveBeenLastCalledWith('miles');
			expect(screen.getByRole('status')).toHaveTextContent('1 song');
		});

		it('searches again when the songs of the library changed, and not on every render', async () => {
			const { host, rerender } = renderLibrary();
			await row(/Help!/);

			await rerender({ folders: [{ ...music, scan: { total: 2, scanned: 1 } }] });
			expect(host.search).toHaveBeenCalledTimes(1);

			await rerender({ revision: 2 });
			expect(host.search).toHaveBeenCalledTimes(2);
		});

		it('says how many songs match when the list does not hold them all', async () => {
			renderLibrary({ page: { songs: [help, soWhat], total: 12345 } });

			await vi.waitFor(() =>
				expect(screen.getByRole('status')).toHaveTextContent(
					'First 2 of 12,345 songs. Search to find the others.'
				)
			);
		});

		it('says when the search failed and keeps the songs it had', async () => {
			vi.spyOn(console, 'warn').mockImplementation(() => {});
			const search = vi
				.fn<LibraryHost['search']>()
				.mockResolvedValueOnce(pageOf(help))
				.mockRejectedValue({ kind: 'db', message: 'disk error' });
			renderLibrary({ search });
			await row(/Help!/);

			await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'x' } });

			expect(await screen.findByText(/The search didn't work/)).toBeInTheDocument();
			expect(await row(/Help!/)).toBeInTheDocument();
		});
	});

	describe('an empty list', () => {
		it('asks for a folder when there is none', async () => {
			renderLibrary({ folders: [], page: pageOf() });

			expect(await screen.findByText('No songs yet')).toBeInTheDocument();
			expect(screen.getByText('Add a folder with music to fill the library.')).toBeInTheDocument();
		});

		it('says that the songs come once the scan is done', async () => {
			renderLibrary({
				folders: [{ path: '/music', scan: { total: null, scanned: 0 } }],
				page: pageOf()
			});

			expect(
				await screen.findByText('The songs show up here once the scan is done.')
			).toBeInTheDocument();
		});

		it('says that the folders have no songs', async () => {
			renderLibrary({ page: pageOf() });

			expect(await screen.findByText('There are no songs in these folders.')).toBeInTheDocument();
		});

		it('says that nothing matches the search', async () => {
			renderLibrary({ page: pageOf() });
			await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'nope' } });

			expect(await screen.findByText('No songs match this search.')).toBeInTheDocument();
		});
	});

	describe('a double-click on a song', () => {
		it('loads it into the deck', async () => {
			const { host } = renderLibrary();

			await fireEvent.dblClick(await row(/So What/));

			expect(host.loadSong).toHaveBeenCalledExactlyOnceWith('id-So What');
			expect(screen.queryByRole('alert')).not.toBeInTheDocument();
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
			const loadSong = vi.fn<LibraryHost['loadSong']>().mockRejectedValue(refusal);
			renderLibrary({ loadSong });

			await fireEvent.dblClick(await row(/So What/));

			expect(await screen.findByRole('alert')).toHaveTextContent(expected);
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
			await screen.findByRole('alert');

			await fireEvent.dblClick(songRow);
			expect(screen.queryByRole('alert')).not.toBeInTheDocument();

			await fireEvent.dblClick(songRow);
			await screen.findByRole('alert');
			await fireEvent.click(button('Dismiss'));
			expect(screen.queryByRole('alert')).not.toBeInTheDocument();
		});
	});

	describe('the folders', () => {
		it('adds every folder the user picks', async () => {
			const { host } = renderLibrary({
				pickFolders: vi.fn<LibraryHost['pickFolders']>(async () => ['/music/a', '/music/b'])
			});

			await fireEvent.click(button('Add a folder'));

			await vi.waitFor(() => expect(host.addFolder).toHaveBeenCalledTimes(2));
			expect(vi.mocked(host.addFolder).mock.calls).toEqual([['/music/a'], ['/music/b']]);
		});

		it('opens one folder picker at a time, and adds nothing when the user cancels', async () => {
			let closePicker: (paths: string[]) => void = () => {};
			const { host } = renderLibrary({
				pickFolders: vi.fn<LibraryHost['pickFolders']>(
					() => new Promise((resolve) => (closePicker = resolve))
				)
			});

			await fireEvent.click(button('Add a folder'));
			expect(button('Add a folder')).toBeDisabled();

			closePicker([]);
			await vi.waitFor(() => expect(button('Add a folder')).toBeEnabled());
			expect(host.addFolder).not.toHaveBeenCalled();
		});

		it.each([
			[{ kind: 'notAFolder' }, 'There is no folder at /music/a.'],
			[{ kind: 'unreadableFolder' }, "/music/a can't be read."],
			[{ kind: 'networkPath' }, '/music/a is on the network.'],
			[{ kind: 'scanRefused' }, "/music/a can't be scanned right now."],
			[{ kind: 'db', message: 'disk error' }, "Couldn't add /music/a to the library."]
		])('says why a folder was not added: %j', async (refusal, expected) => {
			renderLibrary({
				pickFolders: vi.fn<LibraryHost['pickFolders']>(async () => ['/music/a']),
				addFolder: vi.fn<LibraryHost['addFolder']>().mockRejectedValue(refusal)
			});

			await fireEvent.click(button('Add a folder'));

			expect(await screen.findByRole('alert')).toHaveTextContent(expected);
		});

		it('says of every picked folder that was not added why, and adds the others', async () => {
			const { host } = renderLibrary({
				pickFolders: vi.fn<LibraryHost['pickFolders']>(async () => ['/a', '/b', '/c']),
				addFolder: vi
					.fn<LibraryHost['addFolder']>()
					.mockRejectedValueOnce({ kind: 'unreadableFolder' })
					.mockResolvedValueOnce(null)
					.mockRejectedValueOnce({ kind: 'notAFolder' })
			});

			await fireEvent.click(button('Add a folder'));

			await vi.waitFor(() => expect(host.addFolder).toHaveBeenCalledTimes(3));
			const alert = await screen.findByRole('alert');
			expect(alert).toHaveTextContent("/a can't be read.");
			expect(alert).toHaveTextContent('There is no folder at /c.');
			expect(alert).not.toHaveTextContent('/b');

			await fireEvent.click(button('Dismiss'));
			expect(screen.queryByRole('alert')).not.toBeInTheDocument();
		});

		it('says when the folder picker does not open', async () => {
			renderLibrary({
				pickFolders: vi.fn<LibraryHost['pickFolders']>().mockRejectedValue('no portal')
			});

			await fireEvent.click(button('Add a folder'));

			expect(await screen.findByRole('alert')).toHaveTextContent("The folder picker didn't open.");
		});

		it('shows the name and the path of a folder', () => {
			renderLibrary({ folders: [music, { path: 'D:\\Jingles', scan: null }] });

			const [first, second] = within(screen.getByRole('list', { name: 'Folders' })).getAllByRole(
				'listitem'
			);
			expect(first).toHaveTextContent('music');
			expect(first).toHaveTextContent('/home/dj/music');
			expect(second).toHaveTextContent('Jingles');
			expect(within(first).queryByRole('progressbar')).not.toBeInTheDocument();
		});

		it('shows how far a scan is', async () => {
			const { rerender } = renderLibrary({
				folders: [{ path: '/music', scan: { total: null, scanned: 0 } }]
			});

			const progress = screen.getByRole('progressbar');
			expect(progress).not.toHaveAttribute('aria-valuenow');
			expect(screen.getByText('Looking for songs')).toBeInTheDocument();

			await rerender({ folders: [{ path: '/music', scan: { total: 2000, scanned: 500 } }] });

			expect(screen.getByText('Scanning 500 of 2,000')).toBeInTheDocument();
			expect(screen.getByRole('progressbar')).toHaveAttribute('aria-valuenow', '500');
			expect(screen.getByRole('progressbar')).toHaveAttribute('aria-valuemax', '2000');
		});

		it('scans a folder again, but not while it is being scanned', async () => {
			const { host, rerender } = renderLibrary();

			await fireEvent.click(button('Scan again'));
			expect(host.scanFolder).toHaveBeenCalledExactlyOnceWith(music.path);

			await rerender({ folders: [{ ...music, scan: { total: null, scanned: 0 } }] });
			expect(button('Scan again')).toBeDisabled();
		});

		it('says why a folder was not scanned', async () => {
			renderLibrary({
				scanFolder: vi.fn<LibraryHost['scanFolder']>().mockRejectedValue({ kind: 'notAFolder' })
			});

			await fireEvent.click(button('Scan again'));

			expect(await screen.findByRole('alert')).toHaveTextContent(
				'There is no folder at /home/dj/music.'
			);
		});

		it('asks before it removes a folder, and says that the files stay', async () => {
			const { host } = renderLibrary();

			await fireEvent.click(button('Remove'));
			const dialog = screen.getByRole('dialog', { name: 'Remove music from the library?' });
			expect(dialog).toHaveTextContent('The files in /home/dj/music stay where they are.');
			expect(host.removeFolder).not.toHaveBeenCalled();

			await fireEvent.click(within(dialog).getByRole('button', { name: 'Remove' }));
			expect(host.removeFolder).toHaveBeenCalledExactlyOnceWith(music.path);
			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
		});

		it('keeps the folder when the user cancels', async () => {
			const { host } = renderLibrary();

			await fireEvent.click(button('Remove'));
			await fireEvent.click(button('Cancel'));

			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			expect(host.removeFolder).not.toHaveBeenCalled();
		});

		it('says when a folder could not be removed', async () => {
			renderLibrary({
				removeFolder: vi
					.fn<LibraryHost['removeFolder']>()
					.mockRejectedValue({ kind: 'db', message: 'disk error' })
			});

			await fireEvent.click(button('Remove'));
			await fireEvent.click(
				within(screen.getByRole('dialog')).getByRole('button', { name: 'Remove' })
			);

			expect(await screen.findByRole('alert')).toHaveTextContent(
				"Couldn't remove /home/dj/music from the library."
			);
		});
	});
});
