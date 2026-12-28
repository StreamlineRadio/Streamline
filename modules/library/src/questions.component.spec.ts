import { fireEvent, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
	ROW_HEIGHT,
	atLine,
	renderLibrary,
	button,
	row,
	showToast,
	openToasts,
	toastWith,
	messages,
	scrollTo,
	pause,
	folderTree,
	dialog,
	inDialog,
	showFolder,
	clash,
	interactable
} from './library-harness';
import type { DeleteOutcome, LibraryHost } from './types';

describe('Library', () => {
	describe('missing files', () => {
		const dialog = () => screen.getByRole('dialog');
		const inDialog = (name: string) => within(dialog()).getByRole('button', { name });
		const menuItem = (name: string) => screen.getByRole('menuitem', { name });

		const openMenuOf = async (title: RegExp) => {
			await fireEvent.contextMenu(await row(title));
		};
		const outcome = (extra: Partial<DeleteOutcome> = {}): DeleteOutcome => ({
			deleted: 0,
			failed: [],
			removalFailed: false,
			...extra
		});

		it('asks before it deletes from the device, with "Delete permanently" off', async () => {
			const { host } = renderLibrary();
			await fireEvent.click(await row(/Help!/));
			await fireEvent.click(await row(/So What/), { ctrlKey: true });
			await openMenuOf(/So What/);

			await fireEvent.click(menuItem('Delete from device'));

			expect(dialog()).toHaveAccessibleName('Delete from device');
			expect(dialog()).toHaveTextContent('Delete the files of 2 songs from this device?');
			expect(dialog()).toHaveTextContent('They go to the trash, and the songs leave the library.');
			expect(
				within(dialog()).getByRole('checkbox', { name: 'Delete permanently' })
			).not.toBeChecked();
			expect(inDialog('Cancel')).toHaveFocus();
			expect(host.deleteFromDevice).not.toHaveBeenCalled();
		});

		it('says in the question that the files are deleted for good once "Delete permanently" is ticked', async () => {
			renderLibrary();
			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));
			const trashNote = within(dialog()).getByText(
				'They go to the trash, and the songs leave the library.'
			);
			const permanentNote = within(dialog()).getByText(
				"They are deleted for good, and the songs leave the library. This can't be undone."
			);
			expect(trashNote).not.toHaveClass('invisible');
			expect(permanentNote).toHaveClass('invisible');

			await fireEvent.click(within(dialog()).getByRole('checkbox', { name: 'Delete permanently' }));

			expect(trashNote).toHaveClass('invisible');
			expect(permanentNote).not.toHaveClass('invisible');
		});

		it('moves the files to the trash, or deletes them for good with the box ticked', async () => {
			const deleteFromDevice = vi
				.fn<LibraryHost['deleteFromDevice']>()
				.mockResolvedValueOnce(outcome({ deleted: 1 }))
				.mockResolvedValue(outcome({ deleted: 2 }));
			renderLibrary({ deleteFromDevice });

			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));
			expect(dialog()).toHaveTextContent('Delete the file of 1 song from this device?');
			await fireEvent.click(inDialog('Delete'));
			await vi.waitFor(() =>
				expect(openToasts()).toEqual([toastWith('success', '1 file is in the trash.')])
			);
			await openMenuOf(/Help!/);
			await fireEvent.click(menuItem('Delete from device'));
			await fireEvent.click(within(dialog()).getByRole('checkbox', { name: 'Delete permanently' }));
			await fireEvent.click(inDialog('Delete'));

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([
					toastWith('success', '1 file is in the trash.'),
					toastWith('success', '2 files are deleted.')
				])
			);
			expect(deleteFromDevice.mock.calls).toEqual([
				[{ kind: 'entries', folderId: 'all-media', entryIds: [2] }, false],
				[{ kind: 'entries', folderId: 'all-media', entryIds: [1] }, true]
			]);
		});

		it('deletes nothing on "Cancel"', async () => {
			const { host } = renderLibrary();
			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));

			await fireEvent.click(inDialog('Cancel'));

			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			expect(host.deleteFromDevice).not.toHaveBeenCalled();
		});

		it('says when a drive has no trash, and then only offers to delete permanently', async () => {
			const deleteFromDevice = vi
				.fn<LibraryHost['deleteFromDevice']>()
				.mockResolvedValueOnce(
					outcome({ failed: [{ songId: 'song-1', title: 'So What', reason: 'noTrash' }] })
				)
				.mockResolvedValue(outcome({ deleted: 1 }));
			renderLibrary({ deleteFromDevice });
			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));
			await fireEvent.click(inDialog('Delete'));

			await vi.waitFor(() => expect(dialog()).toHaveAccessibleName('No trash'));
			expect(dialog()).toHaveTextContent(
				'The drive of 1 file has no trash. Delete it permanently?'
			);
			expect(dialog()).toHaveTextContent("This can't be undone.");
			expect(within(dialog()).queryByRole('checkbox')).not.toBeInTheDocument();
			expect(within(dialog()).queryByRole('button', { name: 'Delete' })).not.toBeInTheDocument();
			await fireEvent.click(inDialog('Delete permanently'));

			await vi.waitFor(() => expect(messages()).toHaveTextContent('1 file is deleted.'));
			expect(deleteFromDevice).toHaveBeenLastCalledWith(
				{ kind: 'songs', songIds: ['song-1'] },
				true
			);
		});

		it('says nothing of the first round while the question about the drive without a trash is open, and then says it', async () => {
			const deleteFromDevice = vi.fn<LibraryHost['deleteFromDevice']>().mockResolvedValueOnce(
				outcome({
					deleted: 1,
					failed: [
						{ songId: 'song-1', title: 'So What', reason: 'noTrash' },
						{ songId: 'song-0', title: 'Help!', reason: 'inDeck' }
					]
				})
			);
			deleteFromDevice.mockResolvedValue(outcome({ deleted: 1 }));
			renderLibrary({ deleteFromDevice });
			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));
			await fireEvent.click(inDialog('Delete'));
			await vi.waitFor(() => expect(dialog()).toHaveAccessibleName('No trash'));
			await pause(50);

			expect(showToast).not.toHaveBeenCalled();
			await fireEvent.click(inDialog('Delete permanently'));

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([
					toastWith('success', '1 file is in the trash.'),
					toastWith('warning', 'Help! is in a deck, so its file stays.'),
					toastWith('success', '1 file is deleted.')
				])
			);
		});

		it('says that the drive has no trash, as a warning, once that question is cancelled', async () => {
			renderLibrary({
				deleteFromDevice: vi
					.fn<LibraryHost['deleteFromDevice']>()
					.mockResolvedValue(
						outcome({ failed: [{ songId: 'song-1', title: 'So What', reason: 'noTrash' }] })
					)
			});
			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));
			await fireEvent.click(inDialog('Delete'));
			await vi.waitFor(() => expect(dialog()).toHaveAccessibleName('No trash'));
			expect(showToast).not.toHaveBeenCalled();

			await fireEvent.click(inDialog('Cancel'));

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([
					toastWith('warning', 'The drive of So What has no trash, so its file stays.')
				])
			);
		});

		it('says 300 files on a drive without a trash as one toast once that question is cancelled', async () => {
			const noTrash = Array.from({ length: 300 }, (_, i) => ({
				songId: `song-${i + 1}`,
				title: `Song ${i + 1}`,
				reason: 'noTrash' as const
			}));
			renderLibrary({
				deleteFromDevice: vi
					.fn<LibraryHost['deleteFromDevice']>()
					.mockResolvedValue(outcome({ failed: noTrash }))
			});
			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));
			await fireEvent.click(inDialog('Delete'));
			await vi.waitFor(() => expect(dialog()).toHaveAccessibleName('No trash'));

			await fireEvent.click(inDialog('Cancel'));

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([
					toastWith(
						'warning',
						'The drives of 300 songs have no trash, so their files stay: Song 1, Song 2, Song 3 and 297 more.'
					)
				])
			);
		});

		it('says the files that stay as one toast for each reason', async () => {
			const staying = (count: number, reason: 'inDeck' | 'inUse') =>
				Array.from({ length: count }, (_, i) => ({
					songId: `${reason}-${i + 1}`,
					title: `${reason} ${i + 1}`,
					reason
				}));
			renderLibrary({
				deleteFromDevice: vi
					.fn<LibraryHost['deleteFromDevice']>()
					.mockResolvedValue(outcome({ failed: [...staying(2, 'inDeck'), ...staying(2, 'inUse')] }))
			});
			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));
			await fireEvent.click(inDialog('Delete'));

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([
					toastWith(
						'warning',
						'2 songs are in a deck, so their files stay: inDeck 1 and inDeck 2.'
					),
					toastWith(
						'warning',
						'2 songs are open in another program, so their files stay: inUse 1 and inUse 2.'
					)
				])
			);
		});

		it('keeps the files of a drive without a trash when that question is cancelled', async () => {
			const deleteFromDevice = vi
				.fn<LibraryHost['deleteFromDevice']>()
				.mockResolvedValue(
					outcome({ failed: [{ songId: 'song-1', title: 'So What', reason: 'noTrash' }] })
				);
			renderLibrary({ deleteFromDevice });
			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));
			await fireEvent.click(inDialog('Delete'));
			await vi.waitFor(() => expect(dialog()).toHaveAccessibleName('No trash'));

			await fireEvent.click(inDialog('Cancel'));

			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			expect(deleteFromDevice).toHaveBeenCalledTimes(1);
		});

		it('refuses a song in a deck and says so', async () => {
			renderLibrary({
				deleteFromDevice: vi
					.fn<LibraryHost['deleteFromDevice']>()
					.mockResolvedValue(
						outcome({ failed: [{ songId: 'song-1', title: 'So What', reason: 'inDeck' }] })
					)
			});
			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));

			await fireEvent.click(inDialog('Delete'));

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([
					toastWith('warning', 'So What is in a deck, so its file stays.')
				])
			);
		});

		it('names each file that stays with why, and says when the songs of deleted files stay', async () => {
			renderLibrary({
				deleteFromDevice: vi.fn<LibraryHost['deleteFromDevice']>().mockResolvedValue(
					outcome({
						deleted: 1,
						removalFailed: true,
						failed: [
							{ songId: 'a', title: 'Open', reason: 'inUse' },
							{ songId: 'b', title: 'Away', reason: 'gone' },
							{ songId: 'c', title: 'Stuck', reason: 'failed' }
						]
					})
				)
			});
			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));

			await fireEvent.click(inDialog('Delete'));

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([
					toastWith('success', '1 file is in the trash.'),
					toastWith(
						'error',
						'The files are deleted, but their songs are still in the library. Remove them from the library.'
					),
					toastWith('warning', 'Open is open in another program, so its file stays.'),
					toastWith('error', 'Away has no file to delete any more.'),
					toastWith('error', "Couldn't delete the file of Stuck.")
				])
			);
		});

		it('says why it could not delete', async () => {
			renderLibrary({
				deleteFromDevice: vi
					.fn<LibraryHost['deleteFromDevice']>()
					.mockRejectedValue({ kind: 'db', message: 'gone' })
			});
			await openMenuOf(/So What/);
			await fireEvent.click(menuItem('Delete from device'));

			await fireEvent.click(inDialog('Delete'));

			await vi.waitFor(() =>
				expect(openToasts()).toEqual([toastWith('error', "Couldn't delete the files.")])
			);
		});
	});

	describe('removing from the library', () => {
		const askToRemove = async () => {
			await fireEvent.keyDown(await row(/So What/), { key: 'ContextMenu' });
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Remove from the library' }));
		};

		it('asks first, and says that the files stay on disk', async () => {
			const { host } = renderLibrary();
			await fireEvent.click(await row(/Help!/));
			await fireEvent.click(await row(/So What/), { ctrlKey: true });

			await askToRemove();

			const dialog = screen.getByRole('dialog', { name: 'Remove from the library' });
			expect(dialog).toHaveTextContent('Remove 2 songs from the library?');
			expect(dialog).toHaveTextContent('The files stay on your disk.');
			expect(within(dialog).getByRole('button', { name: 'Cancel' })).toHaveFocus();
			expect(host.remove).not.toHaveBeenCalled();
		});

		it('says it in the singular for one song', async () => {
			renderLibrary();

			await askToRemove();

			expect(screen.getByRole('dialog')).toHaveTextContent('Remove 1 song from the library?');
		});

		it('removes the selected entries when the user confirms, and clears the selection', async () => {
			const { host } = renderLibrary();
			await fireEvent.click(await row(/Help!/));
			await fireEvent.click(await row(/So What/), { ctrlKey: true });
			await askToRemove();

			await fireEvent.click(
				within(screen.getByRole('dialog')).getByRole('button', {
					name: 'Remove from the library'
				})
			);

			expect(host.remove).toHaveBeenCalledExactlyOnceWith('all-media', [1, 2]);
			await vi.waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument());
			expect(screen.queryAllByRole('button', { pressed: true })).toHaveLength(0);
		});

		it('removes nothing on "Cancel" and on Escape, and keeps the selection', async () => {
			const { host } = renderLibrary();
			await askToRemove();

			await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			await askToRemove();
			await fireEvent.keyDown(window, { key: 'Escape' });

			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			expect(host.remove).not.toHaveBeenCalled();
			expect(await row(/So What/)).toHaveAttribute('aria-pressed', 'true');
		});

		it('gives the focus back to the row it came from', async () => {
			renderLibrary();
			await askToRemove();

			await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));

			await vi.waitFor(() => expect(screen.getByRole('button', { name: /So What/ })).toHaveFocus());
		});

		describe('that takes a while', () => {
			let finish: () => void;
			let setInFocus: (inFocus: boolean) => Promise<void>;

			beforeEach(async () => {
				const { rerender } = renderLibrary({
					remove: vi.fn<LibraryHost['remove']>(
						() => new Promise((resolve) => (finish = () => resolve(null)))
					)
				});
				setInFocus = (inFocus) => rerender({ inFocus });
				await askToRemove();
				await fireEvent.click(
					within(screen.getByRole('dialog')).getByRole('button', {
						name: 'Remove from the library'
					})
				);
			});

			const isDone = () =>
				vi.waitFor(() => expect(screen.queryAllByRole('button', { pressed: true })).toEqual([]));

			it('leaves the focus alone when the user went to another window, also to a plain part of it', async () => {
				(document.activeElement as HTMLElement).blur();
				await setInFocus(false);

				finish();
				await isDone();
				await tick();

				expect(document.body).toHaveFocus();
			});

			it('leaves the focus in a menu the user opened meanwhile, which stays open', async () => {
				await fireEvent.contextMenu(await row(/Help!/));
				const menu = screen.getByRole('menu');

				finish();
				await isDone();
				await tick();

				expect(menu).toContainElement(document.activeElement as HTMLElement);
			});
		});

		it('says why it could not remove, and keeps the selection', async () => {
			renderLibrary({ remove: vi.fn<LibraryHost['remove']>().mockRejectedValue({ kind: 'busy' }) });
			await askToRemove();

			await fireEvent.click(
				within(screen.getByRole('dialog')).getByRole('button', {
					name: 'Remove from the library'
				})
			);

			await vi.waitFor(() => expect(messages()).toHaveTextContent('Try again in a moment.'));
			expect(await row(/So What/)).toHaveAttribute('aria-pressed', 'true');
		});
	});

	describe('folders', () => {
		beforeEach(() => {
			interactable.styleCursor.mockReturnValue(interactable);
			interactable.draggable.mockReturnValue(interactable);
		});

		describe('"Remove from this folder"', () => {
			const removeFromFolder = async () => {
				await fireEvent.contextMenu(await row(/So What/));
				await fireEvent.click(screen.getByRole('menuitem', { name: 'Remove from this folder' }));
			};

			it('asks first, with "Don\'t ask again" off', async () => {
				const { host } = renderLibrary({ folders: folderTree, startFolderId: 'pop' });

				await removeFromFolder();

				expect(dialog()).toHaveAccessibleName('Remove from this folder');
				expect(dialog()).toHaveTextContent('Remove 1 song from "Pop"?');
				expect(dialog()).toHaveTextContent('They stay in the library and in All media.');
				expect(screen.getByRole('checkbox', { name: "Don't ask again" })).not.toBeChecked();
				await fireEvent.click(inDialog('Remove from this folder'));
				expect(host.remove).toHaveBeenCalledExactlyOnceWith('pop', [2]);
				expect(host.stopAskingBeforeRemoving).not.toHaveBeenCalled();
			});

			it('stops asking with "Don\'t ask again"', async () => {
				const { host } = renderLibrary({ folders: folderTree, startFolderId: 'pop' });
				await removeFromFolder();

				await fireEvent.click(screen.getByRole('checkbox', { name: "Don't ask again" }));
				await fireEvent.click(inDialog('Remove from this folder'));

				expect(host.stopAskingBeforeRemoving).toHaveBeenCalledOnce();
				expect(host.remove).toHaveBeenCalledExactlyOnceWith('pop', [2]);
			});

			it('says so when "Don\'t ask again" is not saved, and still removes', async () => {
				const { host } = renderLibrary({
					folders: folderTree,
					startFolderId: 'pop',
					stopAskingBeforeRemoving: vi
						.fn<LibraryHost['stopAskingBeforeRemoving']>()
						.mockRejectedValue({ kind: 'busy' })
				});
				await removeFromFolder();

				await fireEvent.click(screen.getByRole('checkbox', { name: "Don't ask again" }));
				await fireEvent.click(inDialog('Remove from this folder'));

				expect(host.remove).toHaveBeenCalledExactlyOnceWith('pop', [2]);
				await vi.waitFor(() =>
					expect(openToasts()).toEqual([toastWith('error', 'Couldn\'t save "Don\'t ask again".')])
				);
			});

			it('removes at once while the setting is off, and keeps nothing for Cancel', async () => {
				const off = renderLibrary({
					folders: folderTree,
					startFolderId: 'pop',
					askBeforeRemoving: false
				});
				await removeFromFolder();
				expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
				expect(off.host.remove).toHaveBeenCalledExactlyOnceWith('pop', [2]);
				off.unmount();

				const { host } = renderLibrary({ folders: folderTree, startFolderId: 'pop' });
				await removeFromFolder();
				await fireEvent.click(inDialog('Cancel'));
				expect(host.remove).not.toHaveBeenCalled();
			});
		});

		it('takes the songs of a folder out of the library after asking', async () => {
			const { host } = renderLibrary({ folders: folderTree, startFolderId: 'pop' });
			await fireEvent.contextMenu(await row(/So What/));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Remove from the library' }));

			await fireEvent.click(inDialog('Remove from the library'));

			expect(host.removeFromLibrary).toHaveBeenCalledExactlyOnceWith('pop', [2]);
			expect(host.remove).not.toHaveBeenCalled();
		});

		describe('adding folders from disk', () => {
			const pick = (check: Awaited<ReturnType<LibraryHost['checkAdd']>>) =>
				renderLibrary({
					folders: folderTree,
					pickFolders: vi.fn<LibraryHost['pickFolders']>(async () => check.folders),
					checkAdd: vi.fn<LibraryHost['checkAdd']>(async () => check)
				});

			it('asks with "Keep the subfolders as folders" off, and adds as answered', async () => {
				const { host } = pick({
					folders: [showFolder],
					hasSubfolders: true,
					files: [],
					skipped: [],
					clashes: []
				});

				await fireEvent.click(button('Add a folder'));

				await vi.waitFor(() => expect(dialog()).toHaveAccessibleName('Add a folder'));
				expect(dialog()).toHaveTextContent('Add the songs of this folder to "All media"?');
				const checkbox = screen.getByRole('checkbox', { name: 'Keep the subfolders as folders' });
				expect(checkbox).not.toBeChecked();
				await fireEvent.click(checkbox);
				await fireEvent.click(inDialog('Add'));
				expect(host.add).toHaveBeenCalledExactlyOnceWith({
					paths: [showFolder],
					folderId: 'all-media',
					beforeEntryId: null,
					keepSubfolders: true,
					asFolders: false,
					folderLine: null,
					choices: []
				});
			});

			it('adds nothing for Cancel', async () => {
				const { host } = pick({
					folders: [showFolder],
					hasSubfolders: true,
					files: [],
					skipped: [],
					clashes: []
				});
				await fireEvent.click(button('Add a folder'));
				await vi.waitFor(() => expect(dialog()).toBeInTheDocument());

				await fireEvent.click(inDialog('Cancel'));

				expect(host.add).not.toHaveBeenCalled();
				expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			});

			it('asks about a taken name: "Merge" or the numbered name, and that merging can\'t be undone', async () => {
				const { host } = pick({
					folders: [showFolder],
					hasSubfolders: true,
					files: [],
					skipped: [],
					clashes: [clash(showFolder, 'Show')]
				});
				await fireEvent.click(button('Add a folder'));
				await vi.waitFor(() => expect(dialog()).toBeInTheDocument());
				await fireEvent.click(screen.getByRole('checkbox'));
				await fireEvent.click(inDialog('Add'));

				expect(dialog()).toHaveAccessibleName('This name is taken');
				expect(dialog()).toHaveTextContent('A folder named "Show" is already there.');
				expect(dialog()).toHaveTextContent("Merging can't be undone.");
				expect(screen.queryByRole('checkbox')).not.toBeInTheDocument();
				expect(inDialog('Merge')).toBeInTheDocument();
				await fireEvent.click(inDialog('Use "Show (1)"'));

				expect(host.add).toHaveBeenCalledExactlyOnceWith({
					paths: [showFolder],
					folderId: 'all-media',
					beforeEntryId: null,
					keepSubfolders: true,
					asFolders: false,
					folderLine: null,
					choices: [{ path: showFolder, choice: { kind: 'name', name: 'Show (1)' } }]
				});
			});

			it('asks about several taken names one by one, with "Do this for the others too"', async () => {
				const paths = ['/music/A', '/music/B', '/music/C', '/music/D'];
				const { host } = pick({
					folders: paths,
					hasSubfolders: true,
					files: [],
					skipped: [],
					clashes: paths.map((path) => clash(path, path.slice(-1)))
				});
				await fireEvent.click(button('Add a folder'));
				await vi.waitFor(() => expect(dialog()).toBeInTheDocument());
				await fireEvent.click(screen.getByRole('checkbox'));
				await fireEvent.click(inDialog('Add'));

				const forTheOthers = () =>
					screen.getByRole('checkbox', { name: 'Do this for the others too' });
				expect(dialog()).toHaveTextContent('A folder named "A" is already there.');
				expect(forTheOthers()).not.toBeChecked();
				await fireEvent.click(inDialog('Merge'));
				expect(dialog()).toHaveTextContent('A folder named "B" is already there.');
				expect(forTheOthers()).not.toBeChecked();
				await fireEvent.click(inDialog('Use "B (1)"'));
				expect(dialog()).toHaveTextContent('A folder named "C" is already there.');
				await fireEvent.click(forTheOthers());
				await fireEvent.click(inDialog('Use "C (1)"'));

				expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
				expect(host.add).toHaveBeenCalledExactlyOnceWith({
					paths,
					folderId: 'all-media',
					beforeEntryId: null,
					keepSubfolders: true,
					asFolders: false,
					folderLine: null,
					choices: [
						{ path: '/music/A', choice: { kind: 'merge' } },
						{ path: '/music/B', choice: { kind: 'name', name: 'B (1)' } },
						{ path: '/music/C', choice: { kind: 'name', name: 'C (1)' } },
						{ path: '/music/D', choice: { kind: 'name', name: 'D (1)' } }
					]
				});
			});

			it('asks the last of several taken names without "Do this for the others too"', async () => {
				const paths = ['/music/A', '/music/B'];
				pick({
					folders: paths,
					hasSubfolders: true,
					files: [],
					skipped: [],
					clashes: paths.map((path) => clash(path, path.slice(-1)))
				});
				await fireEvent.click(button('Add a folder'));
				await vi.waitFor(() => expect(dialog()).toBeInTheDocument());
				await fireEvent.click(screen.getByRole('checkbox'));
				await fireEvent.click(inDialog('Add'));
				await fireEvent.click(inDialog('Merge'));

				expect(dialog()).toHaveTextContent('A folder named "B" is already there.');
				expect(screen.queryByRole('checkbox')).not.toBeInTheDocument();
			});

			it('keeps the spot of a drop while it asks', async () => {
				const { host, dropFiles } = renderLibrary({
					total: 10,
					first: [],
					checkAdd: vi.fn<LibraryHost['checkAdd']>(async () => ({
						folders: [showFolder],
						hasSubfolders: false,
						files: [],
						skipped: [],
						clashes: []
					}))
				});
				await screen.findByText('Song 0');
				dropFiles({ paths: [showFolder], ...atLine(3) });
				await vi.waitFor(() => expect(dialog()).toBeInTheDocument());

				await scrollTo(5 * ROW_HEIGHT);
				await fireEvent.click(inDialog('Add'));

				expect(host.add).toHaveBeenCalledExactlyOnceWith(
					expect.objectContaining({ folderId: 'all-media', beforeEntryId: 4 })
				);
			});
		});
	});
});
