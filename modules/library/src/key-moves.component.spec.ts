import { fireEvent, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { describe, expect, it, vi } from 'vitest';
import {
	ROW_HEIGHT,
	LIST_HEIGHT,
	type RenderOptions,
	renderLibrary,
	button,
	list,
	openToasts,
	toastWith,
	messages,
	scrollTo,
	pause,
	renderWithSlowMoves
} from './library-harness';
import type { LibraryHost } from './types';

describe('Library', () => {
	describe('moving songs with Alt and the arrow keys', () => {
		const songRow = (index: number) => screen.findByRole('button', { name: `Song ${index}` });
		const select = async (...indexes: number[]) => {
			for (const [position, index] of indexes.entries()) {
				await fireEvent.click(await songRow(index), { ctrlKey: position > 0 });
			}
		};
		const altArrow = async (target: HTMLElement, key: 'ArrowUp' | 'ArrowDown') => {
			const allowed = await fireEvent.keyDown(target, { key, altKey: true });
			await pause();
			return allowed;
		};

		it('moves the selected song one place up', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await select(3);

			const allowed = await altArrow(await songRow(3), 'ArrowUp');

			expect(host.moveByKeys).toHaveBeenCalledExactlyOnceWith(
				'all-media',
				[4],
				2,
				expect.any(String)
			);
			expect(allowed).toBe(false);
		});

		it('moves the selected song one place down', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await select(3);

			await altArrow(await songRow(3), 'ArrowDown');

			expect(host.moveByKeys).toHaveBeenCalledExactlyOnceWith(
				'all-media',
				[4],
				5,
				expect.any(String)
			);
		});

		it('moves songs that sit together as one block', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await select(2, 3, 4);

			await altArrow(await songRow(3), 'ArrowUp');
			await vi.waitFor(() => expect(host.moveByKeys).toHaveBeenCalledTimes(1));
			await altArrow(await songRow(3), 'ArrowDown');

			expect(host.moveByKeys).toHaveBeenNthCalledWith(
				1,
				'all-media',
				[3, 4, 5],
				1,
				expect.any(String)
			);
			await vi.waitFor(() =>
				expect(host.moveByKeys).toHaveBeenNthCalledWith(
					2,
					'all-media',
					[3, 4, 5],
					6,
					expect.any(String)
				)
			);
		});

		it('moves songs that are apart each one place, and keeps the gaps between them', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await select(2, 6);

			await altArrow(await songRow(2), 'ArrowDown');

			await vi.waitFor(() => expect(host.moveByKeys).toHaveBeenCalledTimes(2));
			expect(host.moveByKeys).toHaveBeenNthCalledWith(1, 'all-media', [3], 4, expect.any(String));
			expect(host.moveByKeys).toHaveBeenNthCalledWith(2, 'all-media', [7], 8, expect.any(String));
		});

		it('moves each block of songs one place up on its own, with the gaps kept', async () => {
			const { host } = renderLibrary({ total: 12, first: [] });
			await select(2, 3, 5, 8, 9);

			await altArrow(await songRow(2), 'ArrowUp');

			await vi.waitFor(() => expect(host.moveByKeys).toHaveBeenCalledTimes(3));
			expect(host.moveByKeys).toHaveBeenNthCalledWith(
				1,
				'all-media',
				[3, 4],
				1,
				expect.any(String)
			);
			expect(host.moveByKeys).toHaveBeenNthCalledWith(2, 'all-media', [6], 4, expect.any(String));
			expect(host.moveByKeys).toHaveBeenNthCalledWith(
				3,
				'all-media',
				[9, 10],
				7,
				expect.any(String)
			);
		});

		it('leaves the songs at the top where they are and moves the others up', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await select(0, 1, 4);

			await altArrow(await songRow(0), 'ArrowUp');

			await vi.waitFor(() =>
				expect(host.moveByKeys).toHaveBeenCalledExactlyOnceWith(
					'all-media',
					[5],
					3,
					expect.any(String)
				)
			);
		});

		it('leaves the songs at the bottom where they are and moves the others down', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await select(5, 8, 9);

			await altArrow(await songRow(5), 'ArrowDown');

			await vi.waitFor(() =>
				expect(host.moveByKeys).toHaveBeenCalledExactlyOnceWith(
					'all-media',
					[6],
					7,
					expect.any(String)
				)
			);
		});

		it('moves nothing when every selected song is at the top', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await select(0, 1);

			await altArrow(await songRow(0), 'ArrowUp');

			expect(host.moveByKeys).not.toHaveBeenCalled();
		});

		it('stops at the first move that fails', async () => {
			const move = vi.fn<LibraryHost['moveByKeys']>().mockRejectedValue({ kind: 'listChanged' });
			renderLibrary({ total: 10, first: [], moveByKeys: move });
			await select(2, 6);

			await altArrow(await songRow(2), 'ArrowUp');

			await vi.waitFor(() =>
				expect(messages()).toHaveTextContent('The list changed while you did that. Try again.')
			);
			expect(move).toHaveBeenCalledOnce();
		});

		it('keeps the selection', async () => {
			renderLibrary({ total: 10, first: [] });
			await select(2, 3);

			await altArrow(await songRow(2), 'ArrowUp');

			await vi.waitFor(() => expect(screen.getByText(/^2 selected/)).toBeInTheDocument());
			expect(await songRow(2)).toHaveAttribute('aria-pressed', 'true');
			expect(await songRow(3)).toHaveAttribute('aria-pressed', 'true');
		});

		it('does nothing at the top or the bottom of the list, and without a selection', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await select(0);
			await altArrow(await songRow(0), 'ArrowUp');
			await select(9);
			await altArrow(await songRow(9), 'ArrowDown');
			await fireEvent.keyDown(await songRow(5), { key: 'Escape' });

			await altArrow(await songRow(5), 'ArrowDown');

			expect(host.moveByKeys).not.toHaveBeenCalled();
		});

		it('does nothing while there is search text', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await select(3);
			await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'song' } });
			await select(3);

			await altArrow(await songRow(3), 'ArrowUp');

			expect(host.moveByKeys).not.toHaveBeenCalled();
		});

		it('finds the places of a selection that is not all in the pages from the host', async () => {
			const { host } = renderLibrary({ total: 1_000, first: [] });
			await select(0);
			await scrollTo(450 * ROW_HEIGHT);
			await fireEvent.click(await songRow(450), { shiftKey: true });
			await vi.waitFor(() => expect(screen.getByText('451 selected · 1,000 songs')).toBeVisible());
			vi.mocked(host.entryIds).mockClear();

			await altArrow(await songRow(450), 'ArrowDown');

			await vi.waitFor(() =>
				expect(host.moveByKeys).toHaveBeenCalledExactlyOnceWith(
					'all-media',
					Array.from({ length: 451 }, (_, index) => index + 1),
					452,
					expect.any(String)
				)
			);
			expect(host.entryIds).toHaveBeenCalledExactlyOnceWith('all-media', '', 0, 2 ** 32 - 1);
		});

		it('moves the song back when the list does not show the first move yet', async () => {
			const list = Array.from({ length: 10 }, (_, index) => index + 1);
			const move = vi.fn<LibraryHost['moveByKeys']>(async () => {
				list.splice(2, 2, 4, 3);
				return null;
			});
			renderLibrary({ total: 10, first: [], moveByKeys: move, entryIds: async () => [...list] });
			await select(2);

			await altArrow(await songRow(2), 'ArrowDown');
			await altArrow(await songRow(2), 'ArrowUp');

			expect(move).toHaveBeenCalledTimes(2);
			expect(move).toHaveBeenNthCalledWith(1, 'all-media', [3], 4, expect.any(String));
			expect(move).toHaveBeenNthCalledWith(2, 'all-media', [3], 2, expect.any(String));
		});

		it('moves the songs that were selected at the press, and leaves the focus on a song that was clicked since', async () => {
			let answer!: (entryIds: number[]) => void;
			const entryIds = vi.fn<LibraryHost['entryIds']>(
				() => new Promise((resolve) => (answer = resolve))
			);
			const { host } = renderLibrary({ total: 10, first: [], entryIds });
			await select(3);

			await altArrow(await songRow(3), 'ArrowDown');
			await select(7);
			(await songRow(7)).focus();
			answer(Array.from({ length: 10 }, (_, index) => index + 1));
			await pause();

			expect(host.moveByKeys).toHaveBeenCalledExactlyOnceWith(
				'all-media',
				[4],
				5,
				expect.any(String)
			);
			expect(await songRow(7)).toHaveFocus();
		});

		it('moves nothing when the list can not be read, and says so for every press that reads it', async () => {
			const { host } = renderLibrary({
				total: 10,
				first: [],
				entryIds: vi.fn<LibraryHost['entryIds']>().mockRejectedValue({ kind: 'listChanged' })
			});
			await select(3);

			await altArrow(await songRow(3), 'ArrowUp');
			await altArrow(await songRow(3), 'ArrowUp');

			expect(openToasts()).toEqual([
				toastWith('warning', 'The list changed while you did that. Try again.'),
				toastWith('warning', 'The list changed while you did that. Try again.')
			]);
			expect(host.moveByKeys).not.toHaveBeenCalled();
		});

		describe('when a key is pressed while songs are moving', () => {
			const LIST_CHANGED = 'The list changed while you did that. Try again.';

			it('moves the songs one place for every press, in the order of the presses', async () => {
				const { move, finishMove, list } = renderWithSlowMoves();
				await select(2);

				for (let press = 0; press < 3; press++) await altArrow(await songRow(2), 'ArrowDown');
				expect(move).toHaveBeenCalledOnce();
				for (const turn of [1, 2, 3]) await finishMove(turn);

				expect(list).toEqual([1, 2, 4, 5, 6, 3, 7, 8, 9, 10]);
			});

			it('moves the song back when the first move is still on its way', async () => {
				const { move, finishMove, list } = renderWithSlowMoves();
				await select(2);

				await altArrow(await songRow(2), 'ArrowDown');
				await altArrow(await songRow(2), 'ArrowUp');
				await finishMove(1);
				await finishMove(2);

				expect(move).toHaveBeenNthCalledWith(2, 'all-media', [3], 2);
				expect(list).toEqual([1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
			});

			it('puts the focus on the row where the song went after the last move', async () => {
				const { finishMove } = renderWithSlowMoves();
				await select(2);

				await altArrow(await songRow(2), 'ArrowDown');
				await altArrow(await songRow(2), 'ArrowDown');
				await finishMove(1);
				await finishMove(2);

				await vi.waitFor(() =>
					expect(document.querySelector('li[data-index="4"] button')).toHaveFocus()
				);
			});

			it('ignores a key that is held down while songs move, so a held key stops when it is let go', async () => {
				const { move, finishMove } = renderWithSlowMoves();
				const holdDown = async () =>
					fireEvent.keyDown(await songRow(2), { key: 'ArrowDown', altKey: true, repeat: true });
				await select(2);

				await altArrow(await songRow(2), 'ArrowDown');
				await holdDown();
				await holdDown();
				await finishMove(1);
				await pause();
				expect(move).toHaveBeenCalledOnce();
				await holdDown();
				await finishMove(2);
				await pause();

				expect(move).toHaveBeenCalledTimes(2);
			});

			it('moves the songs that were selected at each press', async () => {
				const { move, finishMove, list } = renderWithSlowMoves();
				await select(2);

				await altArrow(await songRow(2), 'ArrowDown');
				await select(7);
				await altArrow(await songRow(7), 'ArrowUp');
				await finishMove(1);
				await finishMove(2);

				expect(move).toHaveBeenNthCalledWith(1, 'all-media', [3], 4);
				expect(move).toHaveBeenNthCalledWith(2, 'all-media', [8], 6);
				expect(list).toEqual([1, 2, 4, 3, 5, 6, 8, 7, 9, 10]);
			});

			it('moves the songs one place from where they are when it is their turn, after the list was sorted in another window', async () => {
				const { move, finishMove, list } = renderWithSlowMoves();
				await select(2);

				await altArrow(await songRow(2), 'ArrowDown');
				await altArrow(await songRow(2), 'ArrowDown');
				list.reverse();
				await finishMove(1);
				await finishMove(2);

				expect(move).toHaveBeenNthCalledWith(2, 'all-media', [3], 8);
			});

			it('moves nothing for a press when its songs have left the list by its turn', async () => {
				const { move, entryIds, finishMove, list } = renderWithSlowMoves();
				await select(2);

				await altArrow(await songRow(2), 'ArrowDown');
				await altArrow(await songRow(2), 'ArrowDown');
				list.splice(list.indexOf(3), 1);
				await finishMove(1);
				await vi.waitFor(() => expect(entryIds).toHaveBeenCalledTimes(2));
				await pause();

				expect(move).toHaveBeenCalledOnce();
			});

			it('drops the presses that wait when a move fails, and takes a new press after that', async () => {
				const { move, finishMove, failMove } = renderWithSlowMoves();
				await select(2);

				await altArrow(await songRow(2), 'ArrowDown');
				await altArrow(await songRow(2), 'ArrowDown');
				await failMove(1);
				await vi.waitFor(() => expect(messages()).toHaveTextContent(LIST_CHANGED));
				await pause();
				expect(move).toHaveBeenCalledOnce();
				await altArrow(await songRow(2), 'ArrowDown');
				await finishMove(2);

				expect(move).toHaveBeenCalledTimes(2);
			});

			it('drops the presses that wait when the list can not be read, and says so once', async () => {
				let fail!: (error: unknown) => void;
				const entryIds = vi.fn<LibraryHost['entryIds']>(
					() => new Promise((_resolve, reject) => (fail = reject))
				);
				const { host } = renderLibrary({ total: 10, first: [], entryIds });
				await select(3);

				await altArrow(await songRow(3), 'ArrowUp');
				await altArrow(await songRow(3), 'ArrowUp');
				fail({ kind: 'listChanged' });
				await pause();

				expect(entryIds).toHaveBeenCalledOnce();
				expect(host.moveByKeys).not.toHaveBeenCalled();
				expect(openToasts()).toEqual([toastWith('warning', LIST_CHANGED)]);
			});

			it('moves the songs in the folder where the press was made, after another folder was opened', async () => {
				const { move, entryIds, finishMove } = renderWithSlowMoves({
					folders: [{ id: 'pop', name: 'Pop', children: [] }]
				});
				await select(2);

				await altArrow(await songRow(2), 'ArrowDown');
				await altArrow(await songRow(2), 'ArrowDown');
				await fireEvent.click(button('Pop'));
				await finishMove(1);
				await finishMove(2);

				expect(move).toHaveBeenNthCalledWith(2, 'all-media', [3], 5);
				expect(entryIds).toHaveBeenLastCalledWith('all-media', '', 0, 2 ** 32 - 1);
			});

			describe('when the user changes the order of the list after the press', () => {
				const openSort = async () => {
					await fireEvent.click(screen.getByRole('button', { name: 'Menu' }));
					await fireEvent.click(screen.getByRole('menuitem', { name: 'Sort all' }));
				};

				async function pressTwiceThen(reorder: () => Promise<void>, options: RenderOptions = {}) {
					const view = renderWithSlowMoves(options);
					await select(2);
					await altArrow(await songRow(2), 'ArrowDown');
					await altArrow(await songRow(2), 'ArrowDown');
					await reorder();
					await view.finishMove(1);
					await pause();
					return view;
				}

				it('drops the presses that wait when the list is sorted, and the move that runs ends', async () => {
					const { move, entryIds } = await pressTwiceThen(async () => {
						await openSort();
						await fireEvent.click(screen.getByRole('menuitem', { name: 'Title' }));
						await fireEvent.click(screen.getByRole('menuitem', { name: 'Ascending' }));
					});

					expect(move).toHaveBeenCalledOnce();
					expect(entryIds).toHaveBeenCalledOnce();
				});

				it('drops the presses that wait when the list is shuffled', async () => {
					const { move } = await pressTwiceThen(async () => {
						await openSort();
						await fireEvent.click(screen.getByRole('menuitem', { name: 'Shuffle' }));
					});

					expect(move).toHaveBeenCalledOnce();
				});

				it('drops the presses that wait when a sort is undone', async () => {
					const { move } = await pressTwiceThen(
						async () => {
							await fireEvent.click(screen.getByRole('button', { name: 'Undo' }));
						},
						{ canUndoSort: true }
					);

					expect(move).toHaveBeenCalledOnce();
				});

				it('keeps the presses that wait when the user undoes a sort of the folders', async () => {
					const { move, finishMove } = await pressTwiceThen(
						async () => {
							await fireEvent.click(screen.getByRole('button', { name: 'Undo' }));
						},
						{ undoableFolders: 'sort' }
					);
					await finishMove(2);

					expect(move).toHaveBeenCalledTimes(2);
				});

				it('keeps the presses that wait in a folder when another folder is sorted', async () => {
					const { move, finishMove } = await pressTwiceThen(
						async () => {
							await fireEvent.click(button('Pop'));
							await openSort();
							await fireEvent.click(screen.getByRole('menuitem', { name: 'Shuffle' }));
						},
						{ folders: [{ id: 'pop', name: 'Pop', children: [] }] }
					);
					await finishMove(2);

					expect(move).toHaveBeenCalledTimes(2);
				});
			});

			it('drops the presses that wait when the library closes', async () => {
				const { move, entryIds, finishMove, unmount } = renderWithSlowMoves();
				await select(2);

				await altArrow(await songRow(2), 'ArrowDown');
				await altArrow(await songRow(2), 'ArrowDown');
				unmount();
				await finishMove(1);
				await pause();

				expect(move).toHaveBeenCalledOnce();
				expect(entryIds).toHaveBeenCalledOnce();
			});
		});

		it('says so when the list changed meanwhile', async () => {
			renderLibrary({
				total: 10,
				first: [],
				moveByKeys: vi.fn<LibraryHost['moveByKeys']>().mockRejectedValue({ kind: 'listChanged' })
			});
			await select(3);

			await altArrow(await songRow(3), 'ArrowUp');

			await vi.waitFor(() =>
				expect(messages()).toHaveTextContent('The list changed while you did that. Try again.')
			);
		});

		it('scrolls up to the song that moved up when it was out of view', async () => {
			renderLibrary({ total: 100, first: [] });
			await scrollTo(10 * ROW_HEIGHT);
			await select(10);

			await altArrow(await songRow(10), 'ArrowUp');

			await vi.waitFor(() => expect(list().scrollTop).toBe(9 * ROW_HEIGHT));
		});

		it('scrolls down to the song that moved down when it was at the bottom of the view', async () => {
			renderLibrary({ total: 100, first: [] });
			const lastInView = LIST_HEIGHT / ROW_HEIGHT - 1;
			await select(lastInView);

			await altArrow(await songRow(lastInView), 'ArrowDown');

			await vi.waitFor(() =>
				expect(list().scrollTop).toBe((lastInView + 2) * ROW_HEIGHT - LIST_HEIGHT)
			);
		});

		it('leaves the scroll alone when the song stays in view', async () => {
			renderLibrary({ total: 100, first: [] });
			await select(3);

			await altArrow(await songRow(3), 'ArrowDown');

			await vi.waitFor(() => expect(list().scrollTop).toBe(0));
		});

		describe('when the list changes after the first move', () => {
			function renderWithListChange(change: (list: number[]) => void) {
				const list = Array.from({ length: 100 }, (_, index) => index + 1);
				let moves = 0;
				const move = vi.fn<LibraryHost['moveByKeys']>(async () => {
					if (++moves === 1) change(list);
					return null;
				});
				const entryIds = vi.fn<LibraryHost['entryIds']>(async (_folderId, _text, offset, count) =>
					list.slice(offset, offset + count)
				);
				return renderLibrary({ total: 100, first: [], moveByKeys: move, entryIds });
			}

			it('moves the next block one place from where it is now, after songs came in above it', async () => {
				const { host } = renderWithListChange((list) =>
					list.unshift(...Array.from({ length: 20 }, (_, index) => 1_000 + index))
				);
				await select(3, 6);

				await altArrow(await songRow(3), 'ArrowDown');

				await vi.waitFor(() => expect(host.moveByKeys).toHaveBeenCalledTimes(2));
				expect(host.moveByKeys).toHaveBeenNthCalledWith(1, 'all-media', [4], 5, expect.any(String));
				expect(host.moveByKeys).toHaveBeenNthCalledWith(
					2,
					'all-media',
					[7],
					28,
					expect.any(String)
				);
			});

			it('moves the next block one place from where it is now, after the list was sorted', async () => {
				const { host } = renderWithListChange((list) => list.reverse());
				await select(3, 6);

				await altArrow(await songRow(3), 'ArrowDown');

				await vi.waitFor(() => expect(host.moveByKeys).toHaveBeenCalledTimes(2));
				expect(host.moveByKeys).toHaveBeenNthCalledWith(
					2,
					'all-media',
					[7],
					95,
					expect.any(String)
				);
			});

			it('leaves a block where it is when its songs are no longer next to each other', async () => {
				const { host } = renderWithListChange((list) => list.splice(7, 0, 999));
				await select(2, 6, 7);

				await altArrow(await songRow(2), 'ArrowUp');

				await vi.waitFor(() => expect(host.entryIds).toHaveBeenCalledTimes(2));
				await tick();
				expect(host.moveByKeys).toHaveBeenCalledExactlyOnceWith(
					'all-media',
					[3],
					1,
					expect.any(String)
				);
			});

			it('leaves a block where it is when one of its songs left the list', async () => {
				const { host } = renderWithListChange((list) => list.splice(7, 1));
				await select(2, 6, 7);

				await altArrow(await songRow(2), 'ArrowUp');

				await vi.waitFor(() => expect(host.entryIds).toHaveBeenCalledTimes(2));
				await tick();
				expect(host.moveByKeys).toHaveBeenCalledExactlyOnceWith(
					'all-media',
					[3],
					1,
					expect.any(String)
				);
			});

			it('leaves a block where it is when the song it would pass is selected too', async () => {
				const { host } = renderWithListChange((list) => list.splice(6, 1));
				await select(3, 5, 7);

				await altArrow(await songRow(3), 'ArrowDown');

				await vi.waitFor(() => expect(host.entryIds).toHaveBeenCalledTimes(3));
				await vi.waitFor(() => expect(host.moveByKeys).toHaveBeenCalledTimes(2));
				expect(host.moveByKeys).toHaveBeenNthCalledWith(1, 'all-media', [4], 5, expect.any(String));
				expect(host.moveByKeys).toHaveBeenNthCalledWith(2, 'all-media', [8], 8, expect.any(String));
			});

			it('stops when the list can not be read again, and says so', async () => {
				const move = vi.fn<LibraryHost['moveByKeys']>(async () => null);
				const entryIds = vi
					.fn<LibraryHost['entryIds']>()
					.mockResolvedValueOnce(Array.from({ length: 100 }, (_, index) => index + 1))
					.mockRejectedValue({ kind: 'listChanged' });
				renderLibrary({ total: 100, first: [], moveByKeys: move, entryIds });
				await select(3, 6);

				await altArrow(await songRow(3), 'ArrowDown');

				await vi.waitFor(() =>
					expect(messages()).toHaveTextContent('The list changed while you did that. Try again.')
				);
				expect(move).toHaveBeenCalledExactlyOnceWith('all-media', [4], 5, expect.any(String));
			});
		});

		describe('what "Undo" takes as one move', () => {
			/** The key row of each move, as a number for each row in the order they first come. */
			const keyRows = (host: LibraryHost) => {
				const rows = vi.mocked(host.moveByKeys).mock.calls.map(([, , , keyRow]) => keyRow);
				return rows.map((keyRow) => [...new Set(rows)].indexOf(keyRow));
			};
			const pressAt = async (time: number, index: number, key: 'ArrowUp' | 'ArrowDown') => {
				vi.spyOn(performance, 'now').mockReturnValue(time);
				await altArrow(await songRow(index), key);
			};

			it('is a row of quick presses, up and down, with every block that each of them moves', async () => {
				const { host } = renderLibrary({ total: 10, first: [] });
				await select(2, 6);

				await pressAt(5_000, 2, 'ArrowDown');
				await pressAt(5_900, 2, 'ArrowDown');
				await pressAt(6_800, 2, 'ArrowUp');

				await vi.waitFor(() => expect(keyRows(host)).toEqual([0, 0, 0, 0, 0, 0]));
			});

			it('ends when the next press comes a second later', async () => {
				const { host } = renderLibrary({ total: 10, first: [] });
				await select(2);

				await pressAt(5_000, 2, 'ArrowDown');
				await pressAt(6_000, 2, 'ArrowDown');
				await pressAt(6_900, 2, 'ArrowDown');

				expect(keyRows(host)).toEqual([0, 1, 1]);
			});

			it('ends when other songs are selected', async () => {
				const { host } = renderLibrary({ total: 10, first: [] });
				await select(2);

				await pressAt(5_000, 2, 'ArrowDown');
				await select(6);
				await pressAt(5_100, 6, 'ArrowDown');

				expect(keyRows(host)).toEqual([0, 1]);
			});

			it('goes on while a held key waits for a slow move', async () => {
				const { moveByKeys, finishMove } = renderWithSlowMoves();
				const time = vi.spyOn(performance, 'now');
				const hold = async (at: number) => {
					time.mockReturnValue(at);
					await fireEvent.keyDown(await songRow(2), {
						key: 'ArrowDown',
						altKey: true,
						repeat: true
					});
				};
				await select(2);

				for (const at of [5_000, 5_700, 6_400]) await hold(at);
				await finishMove(1);
				await hold(7_100);
				await finishMove(2);

				expect(new Set(moveByKeys.mock.calls.map(([, , , keyRow]) => keyRow)).size).toBe(1);
				expect(moveByKeys).toHaveBeenCalledTimes(2);
			});
		});

		it('puts the focus on the row where the first song that moved up went', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await select(0, 4, 7);

			await altArrow(await songRow(0), 'ArrowUp');

			await vi.waitFor(() => expect(host.moveByKeys).toHaveBeenCalledTimes(2));
			await vi.waitFor(() =>
				expect(document.querySelector('li[data-index="3"] button')).toHaveFocus()
			);
		});

		it('puts the focus on the row where the song went', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await select(3);

			await altArrow(await songRow(3), 'ArrowUp');

			await vi.waitFor(() => expect(host.moveByKeys).toHaveBeenCalledOnce());
			await vi.waitFor(() =>
				expect(document.querySelector('li[data-index="2"] button')).toHaveFocus()
			);
		});
	});
});
