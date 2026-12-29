import { fireEvent, screen } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
	renderLibrary,
	button,
	row,
	openToasts,
	pause,
	toastWith,
	folderTree,
	treeRow,
	dialog,
	inDialog,
	menuNames,
	taken,
	orderTree,
	interactable
} from './library-harness';
import type { LibraryHost } from './types';

describe('Library', () => {
	describe('folders', () => {
		beforeEach(() => {
			interactable.styleCursor.mockReturnValue(interactable);
			interactable.draggable.mockReturnValue(interactable);
		});

		describe('the folder menu in the tree', () => {
			it('has what changes the folder, and only "New folder" on All media', async () => {
				renderLibrary({ folders: folderTree });

				await fireEvent.contextMenu(button('Pop'));
				expect(menuNames('Folders')).toEqual([
					'New folder',
					'Rename',
					'Move to',
					'Sort subfolders by name',
					'Delete'
				]);
				await fireEvent.keyDown(screen.getByRole('menuitem', { name: 'New folder' }), {
					key: 'Escape'
				});

				await fireEvent.contextMenu(button('All media'));
				expect(menuNames('Folders')).toEqual(['New folder', 'Sort folders by name']);
			});

			it('creates a folder, and offers the free numbered name when the name is taken', async () => {
				const createFolder = vi
					.fn<LibraryHost['createFolder']>()
					.mockRejectedValueOnce(taken('Pop', 'Pop (1)'))
					.mockResolvedValue('pop-1');
				renderLibrary({ folders: folderTree, createFolder });
				await row(/Help!/);

				await fireEvent.click(button('New folder'));
				expect(dialog()).toHaveAccessibleName('New folder');
				await fireEvent.input(screen.getByRole('textbox', { name: 'Name' }), {
					target: { value: 'pop' }
				});
				await fireEvent.click(inDialog('Create'));

				await vi.waitFor(() =>
					expect(dialog()).toHaveTextContent('A folder named "Pop" is already there.')
				);
				await fireEvent.click(inDialog('Use "Pop (1)"'));
				expect(createFolder.mock.calls).toEqual([
					[null, 'pop'],
					[null, 'Pop (1)']
				]);
				await vi.waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument());
			});

			it('creates a subfolder from the menu of a folder, which unfolds to show it', async () => {
				const { host } = renderLibrary({ folders: folderTree });
				await fireEvent.contextMenu(button('Show'));
				await fireEvent.click(screen.getByRole('menuitem', { name: 'New folder' }));
				await fireEvent.input(screen.getByRole('textbox', { name: 'Name' }), {
					target: { value: 'Ads' }
				});

				await fireEvent.click(inDialog('Create'));

				expect(host.createFolder).toHaveBeenCalledExactlyOnceWith('show', 'Ads');
				await vi.waitFor(() => expect(button('Jingles')).toBeInTheDocument());
			});

			it('renames a folder, and asks to merge or number on a taken name, then follows the merge', async () => {
				const renameFolder = vi
					.fn<LibraryHost['renameFolder']>()
					.mockRejectedValueOnce(taken('Show', 'Show (1)'))
					.mockResolvedValue('show');
				const { host } = renderLibrary({ folders: folderTree, startFolderId: 'pop', renameFolder });
				await fireEvent.contextMenu(button('Pop'));
				await fireEvent.click(screen.getByRole('menuitem', { name: 'Rename' }));
				expect(screen.getByRole('textbox', { name: 'Name' })).toHaveValue('Pop');
				await fireEvent.input(screen.getByRole('textbox', { name: 'Name' }), {
					target: { value: 'Show' }
				});

				await fireEvent.click(inDialog('Rename'));
				await vi.waitFor(() => expect(dialog()).toHaveAccessibleName('This name is taken'));
				expect(dialog()).toHaveTextContent("Merging can't be undone.");
				await fireEvent.click(inDialog('Merge'));

				expect(renameFolder.mock.calls).toEqual([
					['pop', 'Show', 'refuse'],
					['pop', 'Show', 'merge']
				]);
				await vi.waitFor(() => expect(host.saveOpenFolder).toHaveBeenCalledWith('show'));
			});

			it('moves a folder from its menu, never into itself or a folder of its own', async () => {
				const { host } = renderLibrary({ folders: folderTree });
				await fireEvent.contextMenu(button('Show'));
				await fireEvent.click(screen.getByRole('menuitem', { name: 'Move to' }));

				expect(screen.queryByRole('menuitem', { name: 'Show / Jingles' })).not.toBeInTheDocument();
				expect(screen.queryByRole('menuitem', { name: 'Top level' })).not.toBeInTheDocument();
				await fireEvent.click(screen.getByRole('menuitem', { name: 'Pop' }));

				expect(host.moveFolder).toHaveBeenCalledExactlyOnceWith('show', 'pop', null, 'refuse');
			});

			it('deletes a folder after asking, every time', async () => {
				const { host } = renderLibrary({ folders: folderTree });
				await fireEvent.contextMenu(button('Show'));
				await fireEvent.click(screen.getByRole('menuitem', { name: 'Delete' }));

				expect(dialog()).toHaveAccessibleName('Delete folder');
				expect(dialog()).toHaveTextContent('Delete "Show" and its subfolders?');
				expect(dialog()).toHaveTextContent('The songs stay in the library and in All media.');
				expect(screen.queryByRole('checkbox')).not.toBeInTheDocument();
				await fireEvent.click(inDialog('Delete'));

				expect(host.deleteFolder).toHaveBeenCalledExactlyOnceWith('show');
			});
		});

		describe('the order of the folders', () => {
			describe('the order in the menus', () => {
				it('lists "Move to folder" and "Add to folder" in the order of the tree, not by name', async () => {
					renderLibrary({ folders: orderTree, startFolderId: 'mango' });
					await fireEvent.contextMenu(await row(/So What/));

					await fireEvent.click(screen.getByRole('menuitem', { name: 'Move to folder' }));
					expect(menuNames('Move to folder')).toEqual([
						'Zebra',
						'Zebra / Zulu',
						'Zebra / Alpha',
						'Apple'
					]);
					await fireEvent.keyDown(screen.getByRole('menuitem', { name: 'Apple' }), {
						key: 'Escape'
					});
					await fireEvent.contextMenu(await row(/So What/));
					await fireEvent.click(screen.getByRole('menuitem', { name: 'Add to folder' }));

					expect(menuNames('Add to folder')).toEqual([
						'Zebra',
						'Zebra / Zulu',
						'Zebra / Alpha',
						'Apple',
						'Mango'
					]);
				});

				it('lists the folders of "Move to" in the menu of a folder in the order of the tree', async () => {
					renderLibrary({ folders: orderTree });

					await fireEvent.contextMenu(button('Mango'));
					await fireEvent.click(screen.getByRole('menuitem', { name: 'Move to' }));

					expect(menuNames('Move to')).toEqual(['Zebra', 'Zebra / Zulu', 'Zebra / Alpha', 'Apple']);
				});
			});

			describe('the menu to sort', () => {
				it('sorts the subfolders of a folder by name, from its menu', async () => {
					const { host } = renderLibrary({ folders: orderTree });

					await fireEvent.contextMenu(button('Zebra'));
					await fireEvent.click(screen.getByRole('menuitem', { name: 'Sort subfolders by name' }));

					expect(host.sortFolders).toHaveBeenCalledExactlyOnceWith('zebra');
				});

				it('leaves "Sort subfolders by name" off for a folder with fewer than two subfolders', async () => {
					renderLibrary({ folders: orderTree });

					await fireEvent.contextMenu(button('Apple'));

					expect(screen.getByRole('menuitem', { name: 'Sort subfolders by name' })).toBeDisabled();
				});

				it('sorts the top level from the empty part of the tree, and from All media', async () => {
					const { host } = renderLibrary({ folders: orderTree });

					await fireEvent.contextMenu(document.querySelector('[data-folder-tree]')!);
					expect(menuNames('Folders')).toEqual(['New folder', 'Sort folders by name']);
					await fireEvent.click(screen.getByRole('menuitem', { name: 'Sort folders by name' }));
					await fireEvent.contextMenu(button('All media'));
					await fireEvent.click(screen.getByRole('menuitem', { name: 'Sort folders by name' }));

					expect(host.sortFolders).toHaveBeenCalledTimes(2);
					expect(host.sortFolders).toHaveBeenNthCalledWith(1, null);
					expect(host.sortFolders).toHaveBeenNthCalledWith(2, null);
				});

				it('creates a top level folder from the empty part of the tree too', async () => {
					renderLibrary({ folders: orderTree });

					await fireEvent.contextMenu(document.querySelector('[data-folder-tree]')!);
					await fireEvent.click(screen.getByRole('menuitem', { name: 'New folder' }));

					expect(dialog()).toHaveAccessibleName('New folder');
				});

				it('takes a right click beside a folder name for the menu of that folder', async () => {
					renderLibrary({ folders: orderTree });

					await fireEvent.contextMenu(treeRow('Zebra'));

					expect(menuNames('Folders')).toContain('Sort subfolders by name');
				});

				it('leaves "Sort folders by name" off with fewer than two folders', async () => {
					renderLibrary({ folders: [orderTree[1]] });

					await fireEvent.contextMenu(button('All media'));

					expect(screen.getByRole('menuitem', { name: 'Sort folders by name' })).toBeDisabled();
				});

				it('says when the folders could not be sorted', async () => {
					renderLibrary({
						folders: orderTree,
						sortFolders: vi.fn<LibraryHost['sortFolders']>(async () => {
							throw { kind: 'unknown' };
						})
					});

					await fireEvent.contextMenu(button('All media'));
					await fireEvent.click(screen.getByRole('menuitem', { name: 'Sort folders by name' }));

					await vi.waitFor(() =>
						expect(openToasts()).toEqual([toastWith('error', "Couldn't sort the folders.")])
					);
				});
			});

			describe('"Undo" of a sort of folders', () => {
				it('shows in every folder, and undoes the sort of folders and not that of a list', async () => {
					const { host } = renderLibrary({ folders: orderTree, undoableFolders: 'sort' });
					await row(/Help!/);

					await fireEvent.click(screen.getByRole('button', { name: 'Undo' }));

					expect(host.undoFolders).toHaveBeenCalledOnce();
					expect(host.undoSort).not.toHaveBeenCalled();
					expect(screen.getByRole('button', { name: 'Undo' })).toHaveAttribute(
						'title',
						'Put the folders back in the order they had before the sort'
					);
				});

				it('undoes it with Ctrl+Z, in the folder tree too', async () => {
					const { host } = renderLibrary({ folders: orderTree, undoableFolders: 'sort' });
					await row(/Help!/);

					const allowed = await fireEvent.keyDown(button('Zebra'), { key: 'z', ctrlKey: true });

					expect(host.undoFolders).toHaveBeenCalledOnce();
					expect(host.undoSort).not.toHaveBeenCalled();
					expect(allowed).toBe(false);
				});

				it('puts a moved folder back with the button and with Ctrl+Z, and says what it does', async () => {
					const { host } = renderLibrary({ folders: orderTree, undoableFolders: 'move' });
					await row(/Help!/);
					const undoButton = screen.getByRole('button', { name: 'Undo' });
					expect(undoButton).toHaveAttribute('title', 'Put the folder back where it was');

					await fireEvent.click(undoButton);
					await pause();
					await fireEvent.keyDown(button('Zebra'), { key: 'z', ctrlKey: true });

					expect(host.undoFolders).toHaveBeenCalledTimes(2);
					expect(host.undoSort).not.toHaveBeenCalled();
					expect(openToasts()).toEqual([]);
				});

				it.each([
					[1, '"Live" is back without 1 song that isn\'t in the merged folder any more.'],
					[1200, '"Live" is back without 1,200 songs that aren\'t in the merged folder any more.']
				])('says that a folder came back without %i of its songs', async (count, text) => {
					renderLibrary({
						folders: orderTree,
						undoableFolders: 'move',
						undoFolders: vi
							.fn<LibraryHost['undoFolders']>()
							.mockResolvedValue({ folderName: 'Live', count })
					});
					await row(/Help!/);

					await fireEvent.click(screen.getByRole('button', { name: 'Undo' }));

					await vi.waitFor(() => expect(openToasts()).toEqual([toastWith('info', text)]));
				});

				it('says why a moved folder can not go back', async () => {
					renderLibrary({
						folders: orderTree,
						undoableFolders: 'move',
						undoFolders: vi
							.fn<LibraryHost['undoFolders']>()
							.mockRejectedValue({ kind: 'folderCannotGoBack', name: 'Live', problem: 'nameTaken' })
					});
					await row(/Help!/);

					await fireEvent.click(screen.getByRole('button', { name: 'Undo' }));

					await vi.waitFor(() =>
						expect(openToasts()).toEqual([
							toastWith(
								'warning',
								'"Live" can\'t go back, because another folder in its old place has that name now.'
							)
						])
					);
				});

				it('is not there when nothing can be undone', async () => {
					const { host } = renderLibrary({ folders: orderTree });
					await row(/Help!/);

					await fireEvent.keyDown(button('Zebra'), { key: 'z', ctrlKey: true });

					expect(screen.queryByRole('button', { name: 'Undo' })).not.toBeInTheDocument();
					expect(host.undoFolders).not.toHaveBeenCalled();
				});

				it('still undoes the sort of a list when no sort of folders can be undone', async () => {
					const { host } = renderLibrary({ folders: orderTree, canUndoSort: true });
					await row(/Help!/);

					await fireEvent.click(screen.getByRole('button', { name: 'Undo' }));

					expect(host.undoSort).toHaveBeenCalledExactlyOnceWith('all-media');
					expect(host.undoFolders).not.toHaveBeenCalled();
				});
			});
		});
	});
});
