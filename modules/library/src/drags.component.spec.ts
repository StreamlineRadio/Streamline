import { fireEvent, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
	ROW_HEIGHT,
	LIST_HEIGHT,
	LIST_TOP,
	LIST_LEFT,
	pageAt,
	type RenderOptions,
	renderLibrary,
	button,
	row,
	list,
	songList,
	songDrag,
	dropLine,
	openToasts,
	toastWith,
	messages,
	showToast,
	scrollTo,
	pause,
	atLine,
	lineUnder,
	renderWithSlowMoves,
	folderTree,
	treeRow,
	dialog,
	inDialog,
	showFolder,
	clash,
	dragBy,
	onRow,
	overTree,
	orderTree,
	interactable
} from './library-harness';
import type { LibraryHost, Position } from './types';

describe('Library', () => {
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

			await vi.waitFor(() =>
				expect(host.add).toHaveBeenCalledExactlyOnceWith({
					paths: ['/music/a.mp3', '/music/b.mp3'],
					folderId: 'all-media',
					beforeEntryId: 4,
					keepSubfolders: false,
					asFolders: false,
					folderLine: null,
					choices: []
				})
			);
		});

		it('adds at the bottom when the files are dropped below the last row', async () => {
			const { host, dropFiles } = renderLibrary({ total: 3, first: [] });
			await screen.findByText('Song 0');

			dropFiles({ paths: ['/music/a.mp3'], ...atLine(8) });

			await vi.waitFor(() =>
				expect(host.add).toHaveBeenCalledExactlyOnceWith({
					paths: ['/music/a.mp3'],
					folderId: 'all-media',
					beforeEntryId: null,
					keepSubfolders: false,
					asFolders: false,
					folderLine: null,
					choices: []
				})
			);
		});

		it('adds at the bottom when the files are dropped elsewhere in the window, or while there is search text', async () => {
			const { host, dropFiles } = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');

			dropFiles({ paths: ['/music/a.mp3'], x: LIST_LEFT + 20, y: LIST_TOP - 30 });
			await vi.waitFor(() =>
				expect(host.add).toHaveBeenLastCalledWith({
					paths: ['/music/a.mp3'],
					folderId: 'all-media',
					beforeEntryId: null,
					keepSubfolders: false,
					asFolders: false,
					folderLine: null,
					choices: []
				})
			);

			await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'song' } });
			dropFiles({ paths: ['/music/b.mp3'], ...atLine(3) });
			await vi.waitFor(() =>
				expect(host.add).toHaveBeenLastCalledWith({
					paths: ['/music/b.mp3'],
					folderId: 'all-media',
					beforeEntryId: null,
					keepSubfolders: false,
					asFolders: false,
					folderLine: null,
					choices: []
				})
			);
		});

		it('adds nothing when the files are dropped on another window', async () => {
			const { host, dropFiles } = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');
			document.elementFromPoint = vi.fn(() => document.body);

			dropFiles({ paths: ['/music/a.mp3'], ...atLine(3) });

			expect(host.add).not.toHaveBeenCalled();
		});

		it('adds the files dropped on a toast over the window as if they were dropped on the window below it', async () => {
			const toastElement = document.body.appendChild(document.createElement('div'));
			toastElement.dataset.moduleToasts = '';
			const { host, dropFiles } = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');
			// The pointer is over the toast, which lies over the search row, and the list is under it.
			document.elementFromPoint = vi.fn(() => toastElement);
			document.elementsFromPoint = vi.fn(() => [toastElement, list()]);

			dropFiles({ paths: ['/music/a.mp3'], ...atLine(3) });

			await vi.waitFor(() => expect(host.add).toHaveBeenCalledOnce());
			expect(host.add).toHaveBeenCalledWith(expect.objectContaining({ beforeEntryId: 4 }));
			toastElement.remove();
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
			// jsdom sends no scroll event, like a webview that draws its next frame late: the line
			// has to follow the scroll of the list without one.
			vi.useFakeTimers();
			try {
				const view = renderLibrary({ total: 1_000, first: [] });
				await vi.advanceTimersByTimeAsync(0);
				await scrollTo(100 * ROW_HEIGHT);

				await view.rerender({ dragOver: { x: LIST_LEFT + 20, y: LIST_TOP + LIST_HEIGHT - 4 } });
				await vi.advanceTimersByTimeAsync(100);
				expect(list().scrollTop).toBeGreaterThan(100 * ROW_HEIGHT);
				expect(dropLine()).toHaveStyle({ top: `${lineUnder(LIST_HEIGHT - 4)}px` });

				await view.rerender({ dragOver: { x: LIST_LEFT + 20, y: LIST_TOP + 4 } });
				const scrolled = list().scrollTop;
				await vi.advanceTimersByTimeAsync(100);
				expect(list().scrollTop).toBeLessThan(scrolled);
				expect(dropLine()).toHaveStyle({ top: `${lineUnder(4)}px` });

				await view.rerender({ dragOver: atLine(5) });
				const resting = list().scrollTop;
				await vi.advanceTimersByTimeAsync(100);
				expect(list().scrollTop).toBe(resting);
			} finally {
				vi.useRealTimers();
			}
		});
	});

	describe('moving songs by dragging', () => {
		/** The pointer drag the list asked interact.js for, driven by hand. */
		function drag() {
			const { listeners } = songDrag();
			const interaction = { stop: vi.fn() };
			return {
				interaction,
				/** The button goes down on the list with these keys held, and the drag starts there. */
				start: (at: Position, held: PointerEventInit = {}) => {
					void fireEvent.pointerDown(list(), held);
					listeners.start({ clientX0: at.x, clientY0: at.y, interaction });
				},
				move: (at: Position, keys: Partial<typeof NO_KEYS> = {}) =>
					listeners.move({ client: at, interaction, ...NO_KEYS, ...keys }),
				end: (at: Position, keys: Partial<typeof NO_KEYS> = {}) =>
					listeners.end({ client: at, interaction, ...NO_KEYS, ...keys })
			};
		}
		const NO_KEYS = { shiftKey: false, ctrlKey: false, altKey: false };
		const onRow = (index: number, scrolled = 0): Position => ({
			x: LIST_LEFT + 20,
			y: LIST_TOP + index * ROW_HEIGHT + 10 - scrolled
		});

		beforeEach(() => {
			interactable.styleCursor.mockReturnValue(interactable);
			interactable.draggable.mockReturnValue(interactable);
		});

		it('asks interact.js for a drag by the song rows', async () => {
			renderLibrary();
			await row(/Help!/);

			expect(songDrag().allowFrom).toBe('[data-song-row]');
		});

		it('moves the row that is dragged to the line where it is let go', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');
			const pointer = drag();

			pointer.start(onRow(1));
			pointer.move(onRow(5));
			pointer.end(atLine(6));

			expect(host.move).toHaveBeenCalledExactlyOnceWith('all-media', [2], 6);
		});

		it('drops the presses of Alt+Up and Down that wait for a move, when songs are dropped at a line', async () => {
			const { move, entryIds, finishMove } = renderWithSlowMoves();
			const press = async () => {
				await fireEvent.keyDown(await screen.findByRole('button', { name: /Song 2/ }), {
					key: 'ArrowDown',
					altKey: true
				});
				await pause();
			};
			await fireEvent.click(await screen.findByRole('button', { name: /Song 2/ }));
			await press();
			await press();
			const pointer = drag();

			pointer.start(onRow(7));
			pointer.move(onRow(8));
			pointer.end(atLine(9));
			await finishMove(1);
			await finishMove(2);

			expect(move).toHaveBeenCalledTimes(2);
			expect(entryIds).toHaveBeenCalledOnce();
		});

		it('selects the row it drags when that row was not selected', async () => {
			renderLibrary({ total: 10, first: [] });
			await fireEvent.click(await screen.findByRole('button', { name: /Song 0/ }));
			const pointer = drag();

			pointer.start(onRow(3));
			pointer.move(onRow(5));

			await vi.waitFor(() =>
				expect(screen.getByRole('button', { name: /Song 3/ })).toHaveAttribute(
					'aria-pressed',
					'true'
				)
			);
			expect(screen.getAllByRole('button', { pressed: true })).toHaveLength(1);
			pointer.end(onRow(5));
		});

		it('lets the arrow keys go on from the song the drag started on, when no song has the focus', async () => {
			renderLibrary({ total: 10, first: [] });
			await fireEvent.click(await screen.findByRole('button', { name: /Song 0/ }));
			const pointer = drag();
			pointer.start(onRow(3));
			pointer.move(onRow(4));
			pointer.end(onRow(3));

			await fireEvent.keyDown(document.body, { key: 'ArrowDown' });

			await vi.waitFor(() =>
				expect(screen.getByRole('button', { name: /Song 4/ })).toHaveAttribute(
					'aria-pressed',
					'true'
				)
			);
			expect(screen.getAllByRole('button', { pressed: true })).toHaveLength(1);
		});

		it('moves every selected row together when one of them is dragged', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await fireEvent.click(await screen.findByRole('button', { name: /Song 1/ }));
			await fireEvent.click(screen.getByRole('button', { name: /Song 6/ }), { ctrlKey: true });
			const pointer = drag();

			pointer.start(onRow(6));
			pointer.move(onRow(8));
			pointer.end(atLine(9));

			expect(host.move).toHaveBeenCalledOnce();
			const [, entryIds, line] = vi.mocked(host.move).mock.calls[0];
			expect([...entryIds].sort()).toEqual([2, 7]);
			expect(line).toBe(9);
		});

		it('shows the line of the drop, as it does for files, until the pointer is let go', async () => {
			renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');
			const pointer = drag();

			pointer.start(onRow(1));
			pointer.move(atLine(4));

			await vi.waitFor(() => expect(dropLine()).toHaveStyle({ top: `${4 * ROW_HEIGHT}px` }));
			expect(dropLine()).toHaveClass('bg-secondary-500');
			pointer.end(atLine(4));
			await vi.waitFor(() => expect(dropLine()).toBeNull());
		});

		it('draws no outline around the list, which is for files', async () => {
			renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');
			const pointer = drag();

			pointer.start(onRow(1));
			pointer.move({ x: 2, y: 2 });

			expect(list()).not.toHaveClass('ring-2');
			pointer.end({ x: 2, y: 2 });
		});

		it('dims the rows that are dragged, and no others', async () => {
			renderLibrary({ total: 10, first: [] });
			await fireEvent.click(await screen.findByRole('button', { name: /Song 1/ }));
			const pointer = drag();

			pointer.start(onRow(1));
			pointer.move(onRow(3));

			await vi.waitFor(() =>
				expect(
					screen.getByRole('button', { name: /Song 1/ }).querySelector('.opacity-50')
				).not.toBeNull()
			);
			expect(
				screen.getByRole('button', { name: /Song 2/ }).querySelector('.opacity-50')
			).toBeNull();
			pointer.end(onRow(3));
		});

		it('moves nothing when the row is let go where it was', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');
			const pointer = drag();

			pointer.start(onRow(3));
			pointer.move(atLine(4));
			pointer.end(atLine(4));
			pointer.start(onRow(3));
			pointer.move(atLine(3));
			pointer.end(atLine(3));

			expect(host.move).not.toHaveBeenCalled();
		});

		it('moves nothing when it is let go outside the list', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');
			document.elementFromPoint = vi.fn(() => document.body);
			const pointer = drag();

			pointer.start(onRow(1));
			pointer.move({ x: 900, y: 900 });
			pointer.end({ x: 900, y: 900 });

			expect(host.move).not.toHaveBeenCalled();
		});

		it('moves nothing in the Library while there is search text', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');
			await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'song' } });
			const pointer = drag();

			pointer.start(onRow(1));
			pointer.move(onRow(5));
			await tick();
			expect(dropLine()).toBeNull();
			pointer.end(atLine(6));

			expect(host.move).not.toHaveBeenCalled();
		});

		describe('to the other windows of the app', () => {
			const plain = { shift: false, copy: false };

			/** What the host does with the songs. */
			const outgoing = () => ({
				move: vi.fn(),
				drop: vi.fn(async (): Promise<unknown> => undefined),
				cancel: vi.fn()
			});

			async function dragOut() {
				const songs = outgoing();
				const view = renderLibrary({
					total: 10,
					first: [],
					dragSongs: vi.fn<LibraryHost['dragSongs']>(() => songs)
				});
				await screen.findByText('Song 0');
				return { ...view, songs, pointer: drag() };
			}

			it('tells the host where the selected songs are, and where they are let go', async () => {
				const { host, songs, pointer } = await dragOut();
				await fireEvent.click(await screen.findByRole('button', { name: /Song 4/ }));
				await fireEvent.click(await screen.findByRole('button', { name: /Song 2/ }), {
					ctrlKey: true
				});

				pointer.start(onRow(2));
				pointer.move({ x: 900, y: 20 }, { shiftKey: true });
				pointer.end({ x: 910, y: 25 }, { ctrlKey: true });

				expect(host.dragSongs).toHaveBeenCalledExactlyOnceWith('all-media', [5, 3]);
				expect(songs.move).toHaveBeenCalledExactlyOnceWith({
					x: 900,
					y: 20,
					shift: true,
					copy: false
				});
				expect(songs.drop).toHaveBeenCalledExactlyOnceWith({
					x: 910,
					y: 25,
					shift: false,
					copy: true
				});
				expect(host.move).not.toHaveBeenCalled();
			});

			it('takes the songs that a search found too', async () => {
				const { host, songs, pointer } = await dragOut();
				await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'song' } });

				pointer.start(onRow(1));
				pointer.move({ x: 900, y: 20 });
				pointer.end({ x: 900, y: 20 });

				expect(host.dragSongs).toHaveBeenCalledExactlyOnceWith('all-media', [2]);
				expect(songs.drop).toHaveBeenCalledExactlyOnceWith({ x: 900, y: 20, ...plain });
			});

			it('tells the host that the drag is cancelled, with Escape or as the window goes', async () => {
				const { songs, pointer, unmount } = await dragOut();
				pointer.start(onRow(1));
				pointer.move(onRow(5));
				window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
				expect(songs.cancel).toHaveBeenCalledOnce();

				pointer.start(onRow(1));
				pointer.move(onRow(5));
				unmount();

				expect(songs.cancel).toHaveBeenCalledTimes(2);
				expect(songs.drop).not.toHaveBeenCalled();
			});

			it('says so when the songs can not be read', async () => {
				vi.spyOn(console, 'warn').mockImplementation(() => {});
				const { songs, pointer } = await dragOut();
				songs.drop.mockRejectedValue({ kind: 'db', message: 'disk I/O error' });

				pointer.start(onRow(1));
				pointer.move({ x: 900, y: 20 });
				pointer.end({ x: 900, y: 20 });

				await vi.waitFor(() =>
					expect(showToast).toHaveBeenCalledExactlyOnceWith({
						kind: 'error',
						text: "Couldn't read the songs that you dragged."
					})
				);
			});
		});

		it('does not start on a row that has not come in yet', async () => {
			const { host } = renderLibrary({
				total: 1_000,
				first: [],
				page: vi.fn<LibraryHost['page']>((_folderId, _text, offset) =>
					offset === 0 ? Promise.resolve(pageAt(0, 1_000)) : new Promise(() => {})
				)
			});
			await screen.findByText('Song 0');
			await scrollTo(450 * ROW_HEIGHT);
			const pointer = drag();

			pointer.start(onRow(450, 450 * ROW_HEIGHT));
			pointer.move(onRow(452, 450 * ROW_HEIGHT));

			expect(pointer.interaction.stop).toHaveBeenCalled();
			expect(host.move).not.toHaveBeenCalled();
		});

		it('moves nothing when the user cancels with Escape', async () => {
			const { host } = renderLibrary({ total: 10, first: [] });
			await screen.findByText('Song 0');
			const pointer = drag();

			pointer.start(onRow(1));
			pointer.move(onRow(5));
			window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
			pointer.end(atLine(6));

			expect(host.move).not.toHaveBeenCalled();
			expect(await screen.findByRole('button', { name: 'Song 1' })).toHaveAttribute(
				'aria-pressed',
				'true'
			);
			await vi.waitFor(() => expect(dropLine()).toBeNull());
		});

		describe('the keys while songs are dragged', () => {
			const KEYS = [
				['Ctrl+A', { key: 'a', ctrlKey: true }],
				['Ctrl+Z', { key: 'z', ctrlKey: true }],
				['Down', { key: 'ArrowDown' }],
				['Shift+Up', { key: 'ArrowUp', shiftKey: true }],
				['Alt+Down', { key: 'ArrowDown', altKey: true }],
				['Page Up', { key: 'PageUp' }],
				['Page Down', { key: 'PageDown' }],
				['Home', { key: 'Home' }],
				['End', { key: 'End' }],
				['Space', { key: ' ' }]
			] as const;
			const SCROLL_KEYS = ['ArrowDown', 'ArrowUp', 'PageUp', 'PageDown', 'Home', 'End', ' '];
			const pressedNames = () =>
				screen
					.queryAllByRole('button', { pressed: true })
					.map((pressed) => pressed.textContent!.trim());

			/** Song 3 is dragged, and the pointer is over song 5. */
			async function startDrag() {
				const view = renderLibrary({ total: 10, first: [], canUndoSort: true });
				await screen.findByText('Song 0');
				const pointer = drag();
				pointer.start(onRow(3));
				pointer.move(onRow(5));
				return { ...view, pointer };
			}

			it.each(KEYS)('leaves %s alone until the drop', async (_name, key) => {
				const { host, pointer } = await startDrag();

				await fireEvent.keyDown(document.body, key);

				await tick();
				expect(pressedNames()).toEqual(['Song 3']);
				expect(host.move).not.toHaveBeenCalled();
				expect(host.moveByKeys).not.toHaveBeenCalled();
				expect(host.undoSort).not.toHaveBeenCalled();
				pointer.end(atLine(3));
			});

			it('leaves the arrow keys of a song that has the focus alone too', async () => {
				const { host, pointer } = await startDrag();
				const focused = await screen.findByRole('button', { name: 'Song 3' });
				focused.focus();

				await fireEvent.keyDown(focused, { key: 'ArrowDown' });

				await tick();
				expect(pressedNames()).toEqual(['Song 3']);
				expect(focused).toHaveFocus();
				expect(host.move).not.toHaveBeenCalled();
				pointer.end(atLine(3));
			});

			it.each(SCROLL_KEYS)(
				'keeps %j from scrolling the list under the dragged songs',
				async (key) => {
					const { pointer } = await startDrag();

					expect(await fireEvent.keyDown(document.body, { key })).toBe(false);
					pointer.end(atLine(3));
				}
			);

			it.each([
				['Ctrl+A', { key: 'a', ctrlKey: true }],
				['Cmd+A', { key: 'a', metaKey: true }]
			] as const)('keeps %s from selecting the text of the page', async (_name, key) => {
				const { pointer } = await startDrag();

				expect(await fireEvent.keyDown(document.body, key)).toBe(false);
				pointer.end(atLine(3));
			});

			it('keeps the arrow keys with Alt from scrolling the list too, and leaves Tab alone', async () => {
				const { pointer } = await startDrag();

				expect(await fireEvent.keyDown(document.body, { key: 'ArrowDown', altKey: true })).toBe(
					false
				);
				expect(await fireEvent.keyDown(document.body, { key: 'Tab' })).toBe(true);
				pointer.end(atLine(3));
			});

			it.each(SCROLL_KEYS.slice(2))('leaves %j alone when no songs are dragged', async (key) => {
				renderLibrary({ total: 10, first: [], canUndoSort: true });
				await screen.findByText('Song 0');

				expect(await fireEvent.keyDown(document.body, { key })).toBe(true);
			});

			it('takes the keys again right after the drop', async () => {
				const { pointer } = await startDrag();
				pointer.end(atLine(3));

				await fireEvent.keyDown(document.body, { key: 'a', ctrlKey: true });

				await vi.waitFor(() => expect(pressedNames()).toHaveLength(10));
			});

			it('takes the keys again right after Escape cancelled the drag', async () => {
				const { host, pointer } = await startDrag();
				window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
				pointer.end(atLine(8));

				await fireEvent.keyDown(document.body, { key: 'a', ctrlKey: true });

				await vi.waitFor(() => expect(pressedNames()).toHaveLength(10));
				expect(host.move).not.toHaveBeenCalled();
			});

			it('moves the songs that were selected when the drag started, also when the selection changed meanwhile', async () => {
				const { host, pointer } = await startDrag();

				await fireEvent.click(await screen.findByRole('button', { name: 'Song 6' }));
				pointer.end(atLine(8));

				expect(host.move).toHaveBeenCalledExactlyOnceWith('all-media', [4], 8);
			});
		});

		it('does not take the click that follows a drag for a click on a row', async () => {
			renderLibrary({ total: 10, first: [] });
			await fireEvent.click(await screen.findByRole('button', { name: /Song 1/ }));
			await fireEvent.click(screen.getByRole('button', { name: /Song 6/ }), { ctrlKey: true });
			const pointer = drag();

			pointer.start(onRow(6));
			pointer.move(onRow(8));
			pointer.end(atLine(9));
			await fireEvent.click(screen.getByRole('button', { name: /Song 6/ }));

			expect(screen.getAllByRole('button', { pressed: true })).toHaveLength(2);
			await new Promise((resolve) => setTimeout(resolve, 0));
			await fireEvent.click(screen.getByRole('button', { name: /Song 6/ }));
			expect(screen.getAllByRole('button', { pressed: true })).toHaveLength(1);
		});

		describe('near an edge of the list', () => {
			const SCROLLED = 100 * ROW_HEIGHT;
			/** About the list of a window of 320x240: every row has a part near an edge. */
			const SMALL_LIST = 100;
			const inList = (y: number): Position => ({ x: LIST_LEFT + 20, y: LIST_TOP + y });

			beforeEach(() => void vi.useFakeTimers());
			afterEach(() => void vi.useRealTimers());

			/** A list of this height, scrolled down, of which Song 104 was clicked. */
			async function scrolledList(height = LIST_HEIGHT) {
				const rectOf = vi.mocked(HTMLElement.prototype.getBoundingClientRect);
				const other = rectOf.getMockImplementation()!;
				rectOf.mockImplementation(function (this: HTMLElement) {
					const rect = other.call(this);
					return this.hasAttribute('data-library-list')
						? ({ ...rect, height, bottom: rect.top + height } as DOMRect)
						: rect;
				});
				const view = renderLibrary({ total: 1_000, first: [] });
				await vi.advanceTimersByTimeAsync(0);
				await scrollTo(SCROLLED);
				await fireEvent.click(screen.getByRole('button', { name: 'Song 104' }));
				return { ...view, pointer: drag() };
			}

			const presses = [
				['a plain press', {}],
				['Ctrl', { ctrlKey: true }],
				['Shift', { shiftKey: true }]
			] as const;
			const places = [
				['the last visible row', LIST_HEIGHT, LIST_HEIGHT - 16],
				['the top row of a scrolled list', LIST_HEIGHT, 16],
				['a row of a small list', SMALL_LIST, 76]
			] as const;

			it.each(
				places.flatMap(([place, height, y]) =>
					presses.map(([press, held]) => [press, place, held, height, y] as const)
				)
			)(
				'does not scroll or move anything for %s that shakes on %s',
				async (_press, _place, held, height, y) => {
					const { host, pointer } = await scrolledList(height);

					pointer.start(inList(y), held);
					await vi.advanceTimersByTimeAsync(0);
					pointer.move(inList(y + 5));
					await vi.advanceTimersByTimeAsync(100);
					expect(list().scrollTop).toBe(SCROLLED);
					pointer.end(inList(y + 5));

					expect(host.move).not.toHaveBeenCalled();
				}
			);

			it.each([
				['on into the next row', SMALL_LIST, 76, [92], 1],
				['past the bottom of the list and back', LIST_HEIGHT, 424, [450, 424], 1],
				['past the top of the list and back', LIST_HEIGHT, 16, [-10, 16], -1],
				['to another row and back', LIST_HEIGHT, 424, [220, 424], 1]
			])(
				'scrolls under a drag from an edge row that goes %s',
				async (_way, height, pressedAt, path, direction) => {
					const { pointer } = await scrolledList(height);

					pointer.start(inList(pressedAt));
					for (const y of path) pointer.move(inList(y));
					await vi.advanceTimersByTimeAsync(100);

					expect(Math.sign(list().scrollTop - SCROLLED)).toBe(direction);
					pointer.end({ x: 900, y: 900 });
				}
			);

			it('still scrolls under files from the file manager after a click that shook', async () => {
				const { pointer, rerender } = await scrolledList();

				pointer.start(inList(LIST_HEIGHT - 16));
				pointer.move(inList(LIST_HEIGHT - 11));
				pointer.end(inList(LIST_HEIGHT - 11));
				await rerender({ dragOver: inList(LIST_HEIGHT - 4) });
				await vi.advanceTimersByTimeAsync(100);

				expect(list().scrollTop).toBeGreaterThan(SCROLLED);
			});
		});

		describe('with Ctrl, Cmd or Shift held at the press', () => {
			const selected = () =>
				screen
					.queryAllByRole('button', { pressed: true })
					.map((pressed) => pressed.textContent!.trim());
			const click = async (title: string, held: MouseEventInit = {}) =>
				fireEvent.click(await screen.findByRole('button', { name: title }), held);

			/** Ten songs of which Song 1 was clicked, so a Shift range starts there. */
			async function clickedSong1(options: RenderOptions = {}) {
				const view = renderLibrary({ total: 10, first: [], ...options });
				await screen.findByText('Song 0');
				await click('Song 1');
				return { ...view, pointer: drag() };
			}

			it.each([
				['Ctrl', { ctrlKey: true }],
				['Cmd on a Mac', { metaKey: true }]
			])('adds the song to the selection with %s, and drags all of it', async (_name, held) => {
				const { host, pointer } = await clickedSong1();

				pointer.start(onRow(6), held);
				pointer.move(onRow(8));
				await vi.waitFor(() => expect(selected()).toEqual(['Song 1', 'Song 6']));
				pointer.end(atLine(9));

				expect(host.dragSongs).toHaveBeenCalledExactlyOnceWith('all-media', [2, 7]);
				expect(host.move).toHaveBeenCalledExactlyOnceWith('all-media', [2, 7], 9);
			});

			it.each([
				['the upper half of', 0],
				['the lower half of', 20]
			])(
				'moves no song when let go on %s the row of the press, also when the songs are apart',
				async (_name, down) => {
					const { host, pointer } = await clickedSong1();

					pointer.start(onRow(6), { ctrlKey: true });
					pointer.move(onRow(8));
					pointer.end({ ...onRow(6), y: onRow(6).y + down });
					await pause();

					expect(host.move).not.toHaveBeenCalled();
					expect(selected()).toEqual(['Song 1', 'Song 6']);
				}
			);

			it.each([
				['Ctrl', { ctrlKey: true }],
				['Cmd on a Mac', { metaKey: true }]
			])(
				'takes a selected song out when a press with %s ends on its own row, as a click does',
				async (_name, held) => {
					const { host, pointer } = await clickedSong1();
					await click('Song 6', { ctrlKey: true });

					pointer.start(onRow(6), held);
					pointer.move(onRow(8));
					pointer.end({ ...onRow(6), y: onRow(6).y + 20 });
					await pause();

					expect(host.move).not.toHaveBeenCalled();
					expect(selected()).toEqual(['Song 1']);
				}
			);

			it('drags all the selected songs when a Ctrl press on one of them leaves its row', async () => {
				const { host, pointer } = await clickedSong1();
				await click('Song 6', { ctrlKey: true });

				pointer.start(onRow(6), { ctrlKey: true });
				pointer.move(onRow(8));
				pointer.end(atLine(9));
				await pause();

				expect(host.move).toHaveBeenCalledExactlyOnceWith('all-media', [2, 7], 9);
				expect(selected()).toEqual(['Song 1', 'Song 6']);
			});

			it('takes a selected song out on its row in a search too', async () => {
				const { pointer } = await clickedSong1();
				await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'song' } });
				await click('Song 1');
				await click('Song 6', { ctrlKey: true });

				pointer.start(onRow(6), { ctrlKey: true });
				pointer.move(onRow(8));
				pointer.end(onRow(6));
				await pause();

				expect(selected()).toEqual(['Song 1']);
			});

			it('keeps a selected song that a press with Ctrl and Shift ends on', async () => {
				const { pointer } = await clickedSong1();
				await click('Song 3', { ctrlKey: true });

				pointer.start(onRow(3), { ctrlKey: true, shiftKey: true });
				pointer.move(onRow(5));
				pointer.end(onRow(3));
				await pause();

				expect(selected()).toEqual(['Song 1', 'Song 3']);
			});

			it.each([
				['Ctrl', { ctrlKey: true }],
				['Shift', { shiftKey: true }]
			])(
				'shows no drop line on the row that was pressed with %s, where nothing would move',
				async (_name, held) => {
					const { pointer } = await clickedSong1();

					pointer.start(onRow(3), held);
					pointer.move(onRow(6));
					await vi.waitFor(() => expect(dropLine()).not.toBeNull());
					for (const down of [0, 20]) {
						pointer.move({ ...onRow(3), y: onRow(3).y + down });
						await tick();
						expect(dropLine()).toBeNull();
					}
					pointer.move(onRow(4));
					await tick();

					expect(dropLine()).toHaveStyle({ top: `${4 * ROW_HEIGHT}px` });
					pointer.end(onRow(4));
				}
			);

			it('shows the drop line on the row of a press without keys', async () => {
				const { pointer } = await clickedSong1();

				pointer.start(onRow(3));
				pointer.move(onRow(6));
				pointer.move(onRow(3));
				await tick();

				expect(dropLine()).toHaveStyle({ top: `${3 * ROW_HEIGHT}px` });
				pointer.end(onRow(3));
			});

			it('selects the range with Shift, as a Shift+click does, and drags all of it', async () => {
				const { host, pointer } = await clickedSong1();

				pointer.start(onRow(4), { shiftKey: true });
				pointer.move(onRow(6));
				await vi.waitFor(() =>
					expect(selected()).toEqual(['Song 1', 'Song 2', 'Song 3', 'Song 4'])
				);
				pointer.end(atLine(9));

				expect(host.dragSongs).toHaveBeenCalledExactlyOnceWith('all-media', [2, 3, 4, 5]);
				expect(host.move).toHaveBeenCalledExactlyOnceWith('all-media', [2, 3, 4, 5], 9);
			});

			it('leaves out what is beyond the range with Shift on a selected song, and keeps it with Ctrl too', async () => {
				const { host, pointer } = await clickedSong1();
				await click('Song 5', { shiftKey: true });
				await vi.waitFor(() => expect(selected()).toHaveLength(5));

				pointer.start(onRow(2), { shiftKey: true });
				pointer.move(onRow(7));
				await vi.waitFor(() => expect(selected()).toEqual(['Song 1', 'Song 2']));
				pointer.end(atLine(9));

				expect(host.move).toHaveBeenCalledExactlyOnceWith('all-media', [2, 3], 9);

				await new Promise((resolve) => setTimeout(resolve, 0));
				await click('Song 7', { ctrlKey: true });
				pointer.start(onRow(8), { shiftKey: true, ctrlKey: true });
				pointer.move(onRow(9));
				await vi.waitFor(() =>
					expect(selected()).toEqual(['Song 1', 'Song 2', 'Song 7', 'Song 8'])
				);
				pointer.end(onRow(8));

				expect(host.move).toHaveBeenCalledOnce();
			});

			it('drags only the pressed song with Shift when no song was clicked before', async () => {
				const { host } = renderLibrary({ total: 10, first: [] });
				await screen.findByText('Song 0');
				const pointer = drag();

				pointer.start(onRow(4), { shiftKey: true });
				pointer.move(onRow(6));
				pointer.end(atLine(9));

				expect(host.move).toHaveBeenCalledExactlyOnceWith('all-media', [5], 9);
			});

			/** Song 1 was clicked, and the list is scrolled so far that the host has to say the range. */
			async function farFromTheClickedSong(entryIds: LibraryHost['entryIds']) {
				const view = await clickedSong1({ total: 1_000, entryIds });
				await scrollTo(600 * ROW_HEIGHT);
				await screen.findByText('Song 600');
				const scrolled = (index: number) => onRow(index, 600 * ROW_HEIGHT);
				return { ...view, scrolled };
			}
			const everyEntry = Array.from({ length: 1_000 }, (_, index) => index + 1);
			const range = everyEntry.slice(1, 603);

			it('drags a range that the host has to say, also when it is let go before the answer', async () => {
				let answer: (entryIds: number[]) => void = () => {};
				const { host, pointer, scrolled } = await farFromTheClickedSong(
					() => new Promise((resolve) => (answer = resolve))
				);

				pointer.start(scrolled(602), { shiftKey: true });
				pointer.move(scrolled(604));
				pointer.end(atLine(605, 600 * ROW_HEIGHT));
				await click('Song 602', { shiftKey: true });
				expect(host.dragSongs).not.toHaveBeenCalled();
				answer(everyEntry);

				await vi.waitFor(() =>
					expect(host.move).toHaveBeenCalledExactlyOnceWith('all-media', range, 605)
				);
				expect(host.dragSongs).toHaveBeenCalledExactlyOnceWith('all-media', range);
			});

			it('scrolls when the pointer left the pressed row and came back before the answer', async () => {
				let answer: (entryIds: number[]) => void = () => {};
				const { pointer, scrolled } = await farFromTheClickedSong(
					() => new Promise((resolve) => (answer = resolve))
				);
				const nearTheBottom = { x: LIST_LEFT + 20, y: LIST_TOP + LIST_HEIGHT - 16 };

				pointer.start(nearTheBottom, { shiftKey: true });
				pointer.move(scrolled(604));
				pointer.move(nearTheBottom);
				answer(everyEntry);

				await vi.waitFor(() => expect(list().scrollTop).toBeGreaterThan(600 * ROW_HEIGHT));
				pointer.end({ x: 900, y: 900 });
			});

			/** A range of the host, asked for by a Shift press on Song 602 that moved, and not answered yet. */
			async function waitingForTheRange() {
				let answer: (entryIds: number[]) => void = () => {};
				const view = await farFromTheClickedSong(
					() => new Promise((resolve) => (answer = resolve))
				);
				view.pointer.start(view.scrolled(602), { shiftKey: true });
				view.pointer.move(view.scrolled(604));
				return { ...view, answer: () => answer(everyEntry) };
			}

			it('lands the range where it was let go, also when the list scrolls before the answer', async () => {
				const { host, pointer, answer } = await waitingForTheRange();

				pointer.end(atLine(605, 600 * ROW_HEIGHT));
				await scrollTo(610 * ROW_HEIGHT);
				answer();

				await vi.waitFor(() =>
					expect(host.move).toHaveBeenCalledExactlyOnceWith('all-media', range, 605)
				);
			});

			it('moves no range let go on the pressed row, also when the list scrolls before the answer', async () => {
				const { host, pointer, answer, scrolled } = await waitingForTheRange();

				pointer.end(scrolled(602));
				await scrollTo(610 * ROW_HEIGHT);
				answer();

				await vi.waitFor(() => expect(host.dragSongs).toHaveBeenCalled());
				expect(host.move).not.toHaveBeenCalled();
			});

			it('drops a range on the Library window it was let go on, before the answer', async () => {
				const { host, pointer, answer } = await waitingForTheRange();
				const to = renderLibrary({
					folders: folderTree,
					startFolderId: 'pop',
					total: 10,
					first: []
				});
				await vi.waitFor(() =>
					expect(to.container.querySelector('[data-song-row]')).not.toBeNull()
				);
				const otherList = to.container.querySelector<HTMLElement>('[data-library-list]')!;

				document.elementFromPoint = vi.fn(() => otherList);
				pointer.end(atLine(3));
				document.elementFromPoint = vi.fn(() => list());
				answer();

				await vi.waitFor(() =>
					expect(host.moveTo).toHaveBeenCalledExactlyOnceWith('all-media', range, 'pop', 3)
				);
				expect(host.move).not.toHaveBeenCalled();
				expect(to.container.querySelector('[data-drop-line]')).toBeNull();
			});

			it.each(['Shift', 'Control', 'Alt', 'Meta'])(
				'still drags the range when %s goes down before the host answers',
				async (key) => {
					const { host, pointer, answer } = await waitingForTheRange();

					await fireEvent.keyDown(document.body, { key });
					answer();
					await vi.waitFor(() => expect(host.dragSongs).toHaveBeenCalled());
					pointer.end(atLine(605, 600 * ROW_HEIGHT));

					expect(host.move).toHaveBeenCalledExactlyOnceWith('all-media', range, 605);
				}
			);

			it('gives the range up when another key goes down before the host answers', async () => {
				const { host, answer } = await waitingForTheRange();

				await fireEvent.keyDown(document.body, { key: 'x' });
				answer();
				await pause();

				expect(host.dragSongs).not.toHaveBeenCalled();
			});

			it('drags nothing when Escape is pressed before the host says the range', async () => {
				let answer: (entryIds: number[]) => void = () => {};
				const { host, pointer, scrolled } = await farFromTheClickedSong(
					() => new Promise((resolve) => (answer = resolve))
				);

				pointer.start(scrolled(602), { shiftKey: true });
				pointer.move(scrolled(604));
				await fireEvent.keyDown(document.body, { key: 'Escape' });
				answer(everyEntry);
				await pause();

				expect(host.dragSongs).not.toHaveBeenCalled();
				expect(dropLine()).toBeNull();
			});

			it('drags nothing when the range can not be asked for', async () => {
				const { host, pointer, scrolled } = await farFromTheClickedSong(
					vi.fn<LibraryHost['entryIds']>().mockRejectedValue(new Error('no disk'))
				);

				pointer.start(scrolled(602), { shiftKey: true });
				pointer.move(scrolled(604));
				await vi.waitFor(() => expect(messages()).not.toBeEmptyDOMElement());
				pointer.end(atLine(605, 600 * ROW_HEIGHT));

				expect(host.dragSongs).not.toHaveBeenCalled();
				expect(host.move).not.toHaveBeenCalled();
			});

			it('drags only the song when Ctrl is first held during the drag, which then adds it', async () => {
				const { host, pointer } = await clickedSong1({ folders: folderTree });
				await click('Song 3', { ctrlKey: true });

				pointer.start(onRow(6));
				pointer.move(onRow(8), { ctrlKey: true });
				document.elementFromPoint = vi.fn(() => button('Show'));
				pointer.end(overTree, { ctrlKey: true });

				expect(host.addTo).toHaveBeenCalledExactlyOnceWith('all-media', [7], 'show', null);
				await tick();
				expect(selected()).toEqual(['Song 6']);
			});

			it('still gathers songs that are apart without Ctrl or Shift, also on the row of the press', async () => {
				const { host, pointer } = await clickedSong1();
				await click('Song 6', { ctrlKey: true });

				pointer.start(onRow(6));
				pointer.move(onRow(8));
				pointer.end(onRow(6));

				expect(host.move).toHaveBeenCalledExactlyOnceWith('all-media', [2, 7], 6);
			});

			it('adds the songs to a folder in the tree when Ctrl stays down, also at the height of the press', async () => {
				const { host, pointer } = await clickedSong1({ folders: folderTree });

				pointer.start(onRow(6), { ctrlKey: true });
				document.elementFromPoint = vi.fn(() => button('Show'));
				pointer.move(overTree, { ctrlKey: true });
				pointer.end({ x: 1, y: onRow(6).y }, { ctrlKey: true });

				expect(host.addTo).toHaveBeenCalledExactlyOnceWith('all-media', [2, 7], 'show', null);
			});

			it('moves to another Library window also at the height of the row of the press', async () => {
				const from = renderLibrary({ folders: folderTree, total: 10, first: [] });
				await screen.findByText('Song 0');
				const pointer = drag();
				const to = renderLibrary({
					folders: folderTree,
					startFolderId: 'pop',
					total: 10,
					first: []
				});
				await vi.waitFor(() => expect(screen.getAllByText('Song 0')).toHaveLength(2));
				const otherList = to.container.querySelector<HTMLElement>('[data-library-list]')!;

				pointer.start(onRow(6), { ctrlKey: true });
				document.elementFromPoint = vi.fn(() => otherList);
				pointer.move(onRow(8));
				pointer.end(onRow(6));

				expect(from.host.moveTo).toHaveBeenCalledExactlyOnceWith('all-media', [7], 'pop', 6);
			});

			it('takes the songs of a search to the other windows, with the song that joined', async () => {
				const { host, pointer } = await clickedSong1();
				await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'song' } });
				await click('Song 1');

				pointer.start(onRow(6), { ctrlKey: true });
				pointer.move(onRow(8));
				pointer.end(atLine(9));

				expect(host.dragSongs).toHaveBeenCalledExactlyOnceWith('all-media', [2, 7]);
				expect(host.move).not.toHaveBeenCalled();
			});

			it.each([
				['Ctrl', { ctrlKey: true }],
				['Shift', { shiftKey: true }]
			])(
				'takes no click for the release after Escape, with %s held at the press',
				async (_name, held) => {
					const { pointer } = await clickedSong1();

					pointer.start(onRow(3), held);
					pointer.move(onRow(5));
					await vi.waitFor(() => expect(selected()).toContain('Song 3'));
					const joined = selected();
					await fireEvent.keyDown(document.body, { key: 'Escape' });
					await pause();
					await fireEvent.pointerUp(list());
					await click('Song 3', held);
					await pause();

					expect(selected()).toEqual(joined);

					await click('Song 3', { ctrlKey: true });

					expect(selected()).not.toContain('Song 3');
				}
			);

			it.each([
				['the pointer gets lost', () => fireEvent.pointerCancel(window)],
				['the button goes down again', () => fireEvent.pointerDown(list())]
			])('takes the next click after Escape when %s without a release', async (_name, lose) => {
				const { pointer } = await clickedSong1();

				pointer.start(onRow(3), { ctrlKey: true });
				pointer.move(onRow(5));
				await fireEvent.keyDown(document.body, { key: 'Escape' });
				await pause();
				await lose();
				await fireEvent.pointerUp(list());
				void fireEvent.click(screen.getByRole('button', { name: 'Song 5' }));
				await pause();

				expect(selected()).toEqual(['Song 5']);
			});

			it('still selects only the pressed song on the release after Escape, without keys', async () => {
				const { pointer } = await clickedSong1();
				await click('Song 3', { ctrlKey: true });

				pointer.start(onRow(3));
				pointer.move(onRow(5));
				await fireEvent.keyDown(document.body, { key: 'Escape' });
				await pause();
				await fireEvent.pointerUp(list());
				await click('Song 3');

				expect(selected()).toEqual(['Song 3']);
			});

			it.each(['Escape', 'letting go outside the list'])(
				'keeps the song in the selection and moves nothing after %s',
				async (how) => {
					const { host, pointer } = await clickedSong1();

					pointer.start(onRow(6), { ctrlKey: true });
					pointer.move(onRow(8));
					if (how === 'Escape') {
						await fireEvent.keyDown(document.body, { key: 'Escape' });
					} else {
						document.elementFromPoint = vi.fn(() => document.body);
						pointer.end({ x: 900, y: 900 });
					}
					await pause();

					expect(host.move).not.toHaveBeenCalled();
					expect(selected()).toEqual(['Song 1', 'Song 6']);
				}
			);
		});

		it('says why a move failed, and the line of the drop goes', async () => {
			renderLibrary({
				total: 10,
				first: [],
				move: vi.fn<LibraryHost['move']>().mockRejectedValue({ kind: 'listChanged' })
			});
			await screen.findByText('Song 0');
			const pointer = drag();

			pointer.start(onRow(1));
			pointer.move(onRow(5));
			pointer.end(atLine(6));

			await vi.waitFor(() =>
				expect(messages()).toHaveTextContent('The list changed while you did that. Try again.')
			);
			expect(dropLine()).toBeNull();
		});

		it('scrolls the list while the pointer is near its top or bottom edge, and the line follows', async () => {
			vi.useFakeTimers();
			try {
				renderLibrary({ total: 1_000, first: [] });
				await vi.advanceTimersByTimeAsync(0);
				await scrollTo(100 * ROW_HEIGHT);
				const pointer = drag();

				pointer.start(onRow(102, 100 * ROW_HEIGHT));
				pointer.move({ x: LIST_LEFT + 20, y: LIST_TOP + LIST_HEIGHT - 4 });
				await vi.advanceTimersByTimeAsync(100);
				expect(list().scrollTop).toBeGreaterThan(100 * ROW_HEIGHT);

				pointer.move({ x: LIST_LEFT + 20, y: LIST_TOP + 4 });
				const scrolled = list().scrollTop;
				await vi.advanceTimersByTimeAsync(100);
				expect(list().scrollTop).toBeLessThan(scrolled);

				pointer.move(atLine(5));
				const resting = list().scrollTop;
				await vi.advanceTimersByTimeAsync(100);
				expect(list().scrollTop).toBe(resting);
				pointer.end(atLine(5));
				await vi.advanceTimersByTimeAsync(100);
				expect(list().scrollTop).toBe(resting);
			} finally {
				vi.useRealTimers();
			}
		});
	});

	describe('folders', () => {
		beforeEach(() => {
			interactable.styleCursor.mockReturnValue(interactable);
			interactable.draggable.mockReturnValue(interactable);
		});

		describe('the order of the folders', () => {
			const TREE_ROW = 28;
			const FILES = { files: true, folders: false };
			const FOLDERS = { files: false, folders: true };
			const BOTH = { files: true, folders: true };
			const popFolder = '/music/Pop';
			const file = '/music/a.mp3';

			/** The row at `index` of the tree, from All media at 0, and where on it the pointer is. */
			const at = (index: number, part: 'above' | 'inside' | 'below'): Position => ({
				x: 5,
				y: index * TREE_ROW + { above: 3, inside: 14, below: 25 }[part]
			});
			const treeLine = () => document.querySelector<HTMLElement>('[data-folder-drop-line]');
			const lit = () =>
				[...document.querySelectorAll('[data-folder-tree] [data-highlighted]')].map((entry) =>
					entry.textContent!.trim()
				);
			const rowNames = () =>
				[...document.querySelectorAll('[data-folder-tree] > li')].map((entry) =>
					entry.textContent!.trim()
				);

			/** Lays the rows of the tree out, so a pointer is at the top, the middle or the bottom of one. */
			function layOutTree() {
				const rectOf = vi.mocked(HTMLElement.prototype.getBoundingClientRect);
				const other = rectOf.getMockImplementation()!;
				rectOf.mockImplementation(function (this: HTMLElement) {
					const tree = this.parentElement;
					if (!tree?.matches('[data-folder-tree]')) return other.call(this);
					const top = [...tree.children].indexOf(this) * TREE_ROW;
					return {
						top,
						bottom: top + TREE_ROW,
						left: 0,
						right: 120,
						height: TREE_ROW,
						width: 120,
						x: 0,
						y: top,
						toJSON: () => ({})
					} as DOMRect;
				});
			}

			async function renderOver(under: () => Element, options: RenderOptions = {}) {
				const view = renderLibrary({ folders: orderTree, startFolderId: 'mango', ...options });
				await row(/Help!/);
				layOutTree();
				document.elementFromPoint = vi.fn(() => under());
				return view;
			}

			describe('files and folders from the file manager at a line of the tree', () => {
				it.each([
					['the top of a row', 3, 'above'],
					['the bottom of a row', 3, 'below']
				] as const)(
					'draws a line at %s for a folder, and lights up no folder',
					async (_name, index, edge) => {
						const view = await renderOver(() => button('Mango'));

						await view.rerender({ dragOver: { ...at(index, edge), dragged: FOLDERS } });

						expect(treeLine()).toHaveAttribute('data-edge', edge);
						expect(treeLine()!.closest('li')).toBe(treeRow('Mango'));
						expect(lit()).toEqual([]);
						expect(document.querySelector('[data-folder-tree]')).not.toHaveClass('ring-2');
					}
				);

				it('means into the folder in the middle of a row, with no line', async () => {
					const view = await renderOver(() => button('Mango'));

					await view.rerender({ dragOver: { ...at(3, 'inside'), dragged: FOLDERS } });

					expect(treeLine()).toBeNull();
					expect(lit()).toEqual(['Mango']);
				});

				it('starts the line a level further in below a folder whose subfolders show', async () => {
					const view = await renderOver(() => button('Zebra'));
					await fireEvent.click(button('Show the subfolders of Zebra'));

					await view.rerender({ dragOver: { ...at(1, 'below'), dragged: FOLDERS } });

					expect(treeLine()!.closest('li')).toBe(treeRow('Zebra'));
					expect(treeLine()!.style.left).toBe('12px');
				});

				it('starts the line at the level of the folder below a folder whose subfolders are folded', async () => {
					const view = await renderOver(() => button('Zebra'));

					await view.rerender({ dragOver: { ...at(1, 'below'), dragged: FOLDERS } });

					expect(treeLine()!.style.left).toBe('0px');
				});

				it('sends loose files to All media, which lights up, and draws no line', async () => {
					const view = await renderOver(() => button('Mango'));

					await view.rerender({ dragOver: { ...at(3, 'above'), dragged: FILES } });

					expect(treeLine()).toBeNull();
					expect(lit()).toEqual(['All media']);
				});

				it('draws the line for the folder and lights up All media for the files that come with it', async () => {
					const view = await renderOver(() => button('Mango'));

					await view.rerender({ dragOver: { ...at(3, 'above'), dragged: BOTH } });

					expect(treeLine()).not.toBeNull();
					expect(lit()).toEqual(['All media']);
				});

				it('shows nothing at an edge while the host does not know what is dragged', async () => {
					const view = await renderOver(() => button('Mango'));

					await view.rerender({ dragOver: { ...at(3, 'above'), dragged: null } });

					expect(treeLine()).toBeNull();
					expect(lit()).toEqual([]);
				});

				it('shows no line over All media, which has no edges', async () => {
					const view = await renderOver(() => button('All media'));

					await view.rerender({ dragOver: { ...at(0, 'below'), dragged: FOLDERS } });

					expect(treeLine()).toBeNull();
					expect(lit()).toEqual(['All media']);
				});

				it('moves nothing in the window while the line shows', async () => {
					const view = await renderOver(() => button('Mango'));
					const snapshot = () => ({
						rows: [...document.querySelectorAll('[data-folder-tree] > li')].map((entry) => [
							entry,
							entry.className,
							entry.getAttribute('style')
						]),
						buttons: screen.getAllByRole('button').map((entry) => [entry, entry.className]),
						list: songList().outerHTML,
						status: document.querySelector('[data-library-status]')!.outerHTML
					});
					const before = snapshot();

					await view.rerender({ dragOver: { ...at(3, 'above'), dragged: FOLDERS } });

					const line = treeLine()!;
					expect(line).toHaveClass('absolute', 'pointer-events-none');
					expect(snapshot()).toEqual(before);
					expect(rowNames()).toEqual(['All media', 'Zebra', 'Apple', 'Mango']);
				});

				it('takes the line away when the drag ends', async () => {
					const view = await renderOver(() => button('Mango'));
					await view.rerender({ dragOver: { ...at(3, 'above'), dragged: FOLDERS } });

					await view.rerender({ dragOver: null });

					expect(treeLine()).toBeNull();
				});

				it('shows no line in the tree of another Library window', async () => {
					const view = await renderOver(() => button('Mango'));
					const otherTree = document.createElement('ul');
					otherTree.dataset.folderTree = '';
					document.elementFromPoint = vi.fn(() => otherTree);

					await view.rerender({ dragOver: { ...at(3, 'above'), dragged: FOLDERS } });

					expect(treeLine()).toBeNull();
				});

				it('adds a dropped folder as a top level folder above the folder at the line', async () => {
					const { host, dropFiles } = await renderOver(() => button('Mango'), {
						checkAdd: vi.fn<LibraryHost['checkAdd']>(async () => ({
							folders: [popFolder],
							hasSubfolders: false,
							files: [],
							skipped: [],
							clashes: []
						}))
					});

					dropFiles({ paths: [popFolder, file], ...at(3, 'above') });

					await vi.waitFor(() =>
						expect(host.add).toHaveBeenCalledExactlyOnceWith({
							paths: [popFolder, file],
							folderId: 'all-media',
							beforeEntryId: null,
							keepSubfolders: false,
							asFolders: true,
							folderLine: { beforeFolderId: 'mango' },
							choices: []
						})
					);
					expect(host.checkAdd).toHaveBeenCalledExactlyOnceWith('all-media', [popFolder, file]);
				});

				it('adds a dropped folder at the bottom of the top level from the bottom of the last folder', async () => {
					const { host, dropFiles } = await renderOver(() => button('Mango'), {
						checkAdd: vi.fn<LibraryHost['checkAdd']>(async () => ({
							folders: [popFolder],
							hasSubfolders: false,
							files: [],
							skipped: [],
							clashes: []
						}))
					});

					dropFiles({ paths: [popFolder], ...at(3, 'below') });

					await vi.waitFor(() =>
						expect(host.add).toHaveBeenCalledExactlyOnceWith(
							expect.objectContaining({
								folderId: 'all-media',
								folderLine: { beforeFolderId: null }
							})
						)
					);
				});

				describe('at a line between subfolders', () => {
					/** What the host says of the drop: the outermost folders and files, and what it refuses. */
					const checkOf = (check: Partial<Awaited<ReturnType<LibraryHost['checkAdd']>>>) =>
						vi.fn<LibraryHost['checkAdd']>(async () => ({
							folders: [],
							hasSubfolders: false,
							files: [],
							skipped: [],
							clashes: [],
							...check
						}));

					async function overAlpha(check: Parameters<typeof checkOf>[0]) {
						const view = await renderOver(() => button('Alpha'), {
							checkAdd: checkOf(check)
						});
						await fireEvent.click(button('Show the subfolders of Zebra'));
						return view;
					}

					it('adds the folder to the folder they are in, above the subfolder at the line', async () => {
						const { host, dropFiles } = await overAlpha({ folders: [popFolder] });

						dropFiles({ paths: [popFolder], ...at(3, 'above') });

						await vi.waitFor(() =>
							expect(host.add).toHaveBeenCalledExactlyOnceWith({
								paths: [popFolder],
								folderId: 'zebra',
								beforeEntryId: null,
								keepSubfolders: false,
								asFolders: true,
								folderLine: { beforeFolderId: 'alpha' },
								choices: []
							})
						);
						expect(host.checkAdd).toHaveBeenCalledExactlyOnceWith('zebra', [popFolder]);
					});

					it('sends the loose files that come with the folder to All media, not to the folder', async () => {
						const { host, dropFiles } = await overAlpha({ folders: [popFolder], files: [file] });

						dropFiles({ paths: [popFolder, file], ...at(3, 'above') });

						await vi.waitFor(() => expect(host.add).toHaveBeenCalledTimes(2));
						expect(host.add).toHaveBeenNthCalledWith(1, {
							paths: [popFolder],
							folderId: 'zebra',
							beforeEntryId: null,
							keepSubfolders: false,
							asFolders: true,
							folderLine: { beforeFolderId: 'alpha' },
							choices: []
						});
						expect(host.add).toHaveBeenNthCalledWith(2, {
							paths: [file],
							folderId: 'all-media',
							beforeEntryId: null,
							keepSubfolders: false,
							asFolders: false,
							folderLine: null,
							choices: []
						});
					});

					it('takes a path inside a dropped folder in once, with the folder, not as a loose file', async () => {
						const { host, dropFiles } = await overAlpha({
							folders: [popFolder],
							files: [file]
						});

						dropFiles({
							paths: [popFolder, `${popFolder}/Live`, `${popFolder}/a.mp3`, file],
							...at(3, 'above')
						});

						await vi.waitFor(() => expect(host.add).toHaveBeenCalledTimes(2));
						expect(host.add).toHaveBeenNthCalledWith(
							1,
							expect.objectContaining({ paths: [popFolder], folderId: 'zebra' })
						);
						expect(host.add).toHaveBeenNthCalledWith(
							2,
							expect.objectContaining({ paths: [file], folderId: 'all-media' })
						);
					});

					it('adds nothing to All media when every dropped path is in a dropped folder', async () => {
						const { host, dropFiles } = await overAlpha({ folders: [popFolder] });

						dropFiles({ paths: [popFolder, `${popFolder}/a.mp3`], ...at(3, 'above') });

						await vi.waitFor(() => expect(host.add).toHaveBeenCalledOnce());
						expect(host.add).toHaveBeenCalledWith(
							expect.objectContaining({ paths: [popFolder], folderId: 'zebra' })
						);
					});

					it('names a path the host refuses, which no add holds', async () => {
						const { host, dropFiles } = await overAlpha({
							folders: [popFolder],
							skipped: [{ path: '/music/gone.mp3', reason: 'notFound' }]
						});

						dropFiles({ paths: [popFolder, '/music/gone.mp3'], ...at(3, 'above') });

						await vi.waitFor(() =>
							expect(messages()).toHaveTextContent('There is nothing at /music/gone.mp3.')
						);
						expect(host.add).toHaveBeenCalledExactlyOnceWith(
							expect.objectContaining({ paths: [popFolder] })
						);
					});

					it('names the paths the host refuses for one reason in one toast, however many', async () => {
						const gonePaths = Array.from({ length: 300 }, (_, i) => `/music/gone-${i + 1}.mp3`);
						const { dropFiles } = await overAlpha({
							folders: [popFolder],
							skipped: gonePaths.map((path) => ({ path, reason: 'notFound' }))
						});

						dropFiles({ paths: [popFolder, ...gonePaths], ...at(3, 'above') });

						await vi.waitFor(() =>
							expect(openToasts()).toEqual([
								toastWith(
									'error',
									'There is nothing at 300 paths: /music/gone-1.mp3, /music/gone-2.mp3, /music/gone-3.mp3 and 297 more.'
								)
							])
						);
					});

					it('sends loose files dropped alone on a line to All media', async () => {
						const { host, dropFiles } = await overAlpha({ files: [file] });

						dropFiles({ paths: [file], ...at(3, 'above') });

						await vi.waitFor(() =>
							expect(host.add).toHaveBeenCalledExactlyOnceWith({
								paths: [file],
								folderId: 'all-media',
								beforeEntryId: null,
								keepSubfolders: false,
								asFolders: false,
								folderLine: null,
								choices: []
							})
						);
					});
				});
			});

			describe('folders of the tree dragged to a line', () => {
				const grabbed: Position = { x: 1, y: 1 };
				const pointAt = (grabbedElement: () => Element, overElement: () => Element) => {
					document.elementFromPoint = vi.fn((_x: number, y: number) =>
						y === grabbed.y ? grabbedElement() : overElement()
					);
				};

				/** Grabs the folder, and drags it to the part of a row. */
				async function drag(
					grab: string,
					overButton: string,
					over: Position,
					{ unfold, ...options }: RenderOptions & { unfold?: string } = {}
				) {
					const view = renderLibrary({
						folders: orderTree,
						startFolderId: 'mango',
						...options
					});
					await row(/Help!/);
					layOutTree();
					if (unfold) await fireEvent.click(button(`Show the subfolders of ${unfold}`));
					const pointer = dragBy('[data-folder-row]');
					pointAt(
						() => button(grab),
						() => button(overButton)
					);
					pointer.start(grabbed);
					pointer.move(over);
					await tick();
					return { ...view, pointer, over };
				}

				it('shows the line and moves the folder there, above the folder at the line', async () => {
					const { host, pointer, over } = await drag('Mango', 'Zebra', at(1, 'above'));

					expect(treeLine()!.closest('li')).toBe(treeRow('Zebra'));
					expect(lit()).toEqual([]);
					pointer.end(over);

					expect(host.moveFolder).toHaveBeenCalledExactlyOnceWith(
						'mango',
						null,
						{ beforeFolderId: 'zebra' },
						'refuse'
					);
				});

				it('moves a folder to the bottom of its level from the bottom of the last folder', async () => {
					const { host, pointer, over } = await drag('Apple', 'Mango', at(3, 'below'));

					pointer.end(over);

					expect(host.moveFolder).toHaveBeenCalledExactlyOnceWith(
						'apple',
						null,
						{ beforeFolderId: null },
						'refuse'
					);
				});

				it('moves a folder to the first place of the subfolders of a folder that shows them', async () => {
					const { host, pointer, over } = await drag('Mango', 'Zebra', at(1, 'below'), {
						unfold: 'Zebra'
					});

					expect(treeLine()!.style.left).toBe('12px');
					pointer.end(over);

					expect(host.moveFolder).toHaveBeenCalledExactlyOnceWith(
						'mango',
						'zebra',
						{ beforeFolderId: 'zulu' },
						'refuse'
					);
				});

				describe('at the bottom of the last subfolder of an unfolded folder', () => {
					/** On the bottom edge of Alpha, the last one in Zebra, at `x` from the left of its row. */
					const underAlpha = (x: number): Position => ({ ...at(3, 'below'), x });
					const AFTER_ALPHA = 40;
					const AFTER_ZEBRA = 20;

					it('shows the line after the folder of the level the pointer is at, and moves there', async () => {
						const { host, pointer } = await drag('Mango', 'Alpha', underAlpha(AFTER_ALPHA), {
							unfold: 'Zebra'
						});
						const names = rowNames();
						expect(treeLine()!.closest('li')).toBe(treeRow('Alpha'));
						expect(treeLine()!.style.left).toBe('12px');

						pointer.move(underAlpha(AFTER_ZEBRA));
						await tick();
						expect(treeLine()!.closest('li')).toBe(treeRow('Alpha'));
						expect(treeLine()!.style.left).toBe('0px');
						expect(rowNames()).toEqual(names);
						pointer.end(underAlpha(AFTER_ZEBRA));

						expect(host.moveFolder).toHaveBeenCalledExactlyOnceWith(
							'mango',
							null,
							{ beforeFolderId: 'apple' },
							'refuse'
						);
					});

					it('moves a folder behind the last subfolder from further right', async () => {
						const { host, pointer } = await drag('Mango', 'Alpha', underAlpha(AFTER_ALPHA), {
							unfold: 'Zebra'
						});

						pointer.end(underAlpha(AFTER_ALPHA));

						expect(host.moveFolder).toHaveBeenCalledExactlyOnceWith(
							'mango',
							'zebra',
							{ beforeFolderId: null },
							'refuse'
						);
					});

					it('takes the last subfolder itself out of the folder, to the line after it', async () => {
						const { host, pointer } = await drag('Alpha', 'Alpha', underAlpha(AFTER_ALPHA), {
							unfold: 'Zebra'
						});
						expect(treeLine()).toBeNull();

						pointer.move(underAlpha(AFTER_ZEBRA));
						await tick();
						expect(treeLine()!.style.left).toBe('0px');
						pointer.end(underAlpha(AFTER_ZEBRA));

						expect(host.moveFolder).toHaveBeenCalledExactlyOnceWith(
							'alpha',
							null,
							{ beforeFolderId: 'apple' },
							'refuse'
						);
					});

					it.each([
						['the folder that ends there', 'Zebra'],
						['the folder that comes after it', 'Apple']
					])('shows no line for %s, which is there already', async (_name, grab) => {
						const { host, pointer } = await drag(grab, 'Alpha', underAlpha(AFTER_ZEBRA), {
							unfold: 'Zebra'
						});

						expect(treeLine()).toBeNull();
						pointer.end(underAlpha(AFTER_ZEBRA));

						expect(host.moveFolder).not.toHaveBeenCalled();
					});

					it('leaves everything where it is when the drag is cancelled', async () => {
						const { host, pointer } = await drag('Mango', 'Alpha', underAlpha(AFTER_ZEBRA), {
							unfold: 'Zebra'
						});

						await fireEvent.keyDown(document.body, { key: 'Escape' });
						expect(treeLine()).toBeNull();
						pointer.end(underAlpha(AFTER_ZEBRA));

						expect(host.moveFolder).not.toHaveBeenCalled();
					});

					it('adds a folder from the file manager after the unfolded folder', async () => {
						const { host, dropFiles } = await renderOver(() => button('Alpha'), {
							checkAdd: vi.fn<LibraryHost['checkAdd']>(async () => ({
								folders: [popFolder],
								hasSubfolders: false,
								files: [],
								skipped: [],
								clashes: []
							}))
						});
						await fireEvent.click(button('Show the subfolders of Zebra'));

						dropFiles({ paths: [popFolder], ...underAlpha(AFTER_ZEBRA) });

						await vi.waitFor(() =>
							expect(host.add).toHaveBeenCalledExactlyOnceWith(
								expect.objectContaining({
									folderId: 'all-media',
									folderLine: { beforeFolderId: 'apple' }
								})
							)
						);
					});
				});

				it('says that Undo splits a merge again, when the name is taken at the line', async () => {
					const moveFolder = vi
						.fn<LibraryHost['moveFolder']>()
						.mockRejectedValueOnce({
							kind: 'folderNameTaken',
							name: 'Mango',
							newName: 'Mango (1)',
							canMerge: true
						})
						.mockResolvedValue('other');
					const { host, pointer, over } = await drag('Mango', 'Zebra', at(1, 'above'), {
						moveFolder
					});
					pointer.end(over);
					await vi.waitFor(() => expect(screen.getByRole('dialog')).toBeInTheDocument());

					expect(screen.getByRole('dialog')).toHaveTextContent(
						'You can split them again with Undo.'
					);
					await fireEvent.click(screen.getByRole('button', { name: 'Merge' }));

					expect(host.moveFolder).toHaveBeenLastCalledWith(
						'mango',
						null,
						{ beforeFolderId: 'zebra' },
						'merge'
					);
				});

				it('keeps the middle of a row as "into this folder"', async () => {
					const { host, pointer, over } = await drag('Mango', 'Apple', at(2, 'inside'));

					expect(treeLine()).toBeNull();
					expect(lit()).toEqual(['Apple']);
					pointer.end(over);

					expect(host.moveFolder).toHaveBeenCalledExactlyOnceWith('mango', 'apple', null, 'refuse');
				});

				it.each([
					['above itself', 'Apple', 'Apple', 2, 'above'],
					['below itself', 'Apple', 'Apple', 2, 'below'],
					['above the folder after it', 'Apple', 'Mango', 3, 'above'],
					['below the folder before it', 'Apple', 'Zebra', 1, 'below']
				] as const)(
					'shows no line and does nothing for a folder let go %s',
					async (_name, grab, overButton, index, part) => {
						const { host, pointer, over } = await drag(grab, overButton, at(index, part));

						expect(treeLine()).toBeNull();
						pointer.end(over);

						expect(host.moveFolder).not.toHaveBeenCalled();
					}
				);

				it('refuses a line inside the folder that is dragged', async () => {
					const { host, pointer, over } = await drag('Zebra', 'Alpha', at(3, 'above'), {
						unfold: 'Zebra'
					});

					expect(treeLine()).toBeNull();
					pointer.end(over);

					expect(host.moveFolder).not.toHaveBeenCalled();
				});

				it('moves a top level folder to the bottom of the top level from the empty part of the tree', async () => {
					const { host, pointer } = await drag('Apple', 'Apple', at(2, 'inside'));
					const tree = document.querySelector<HTMLElement>('[data-folder-tree]')!;
					pointAt(
						() => button('Apple'),
						() => tree
					);
					pointer.move({ x: 1, y: 300 });
					await tick();
					expect(tree).toHaveClass('ring-2');
					pointer.end({ x: 1, y: 300 });

					expect(host.moveFolder).toHaveBeenCalledExactlyOnceWith('apple', null, null, 'refuse');
				});

				it('does nothing for the last top level folder let go on the empty part of the tree', async () => {
					const { host, pointer } = await drag('Mango', 'Mango', at(3, 'inside'));
					const tree = document.querySelector<HTMLElement>('[data-folder-tree]')!;
					pointAt(
						() => button('Mango'),
						() => tree
					);
					pointer.move({ x: 1, y: 300 });
					await tick();
					expect(tree).not.toHaveClass('ring-2');
					pointer.end({ x: 1, y: 300 });

					expect(host.moveFolder).not.toHaveBeenCalled();
				});

				it('drags songs to the folder at the edge of its row, with no line', async () => {
					const { host } = await renderOver(() => button('Mango'), {
						startFolderId: 'apple'
					});
					const pointer = dragBy('[data-song-row]');
					pointer.start(onRow(0));
					pointer.move(at(3, 'above'));
					await tick();

					expect(treeLine()).toBeNull();
					expect(lit()).toEqual(['Mango']);
					pointer.end(at(3, 'above'));
					await tick();

					expect(host.moveTo).toHaveBeenCalledExactlyOnceWith('apple', [1], 'mango', null);
				});
			});
		});

		describe('files and folders from the file manager over the tree', () => {
			const popFolder = '/music/Pop';
			const file = '/music/a.mp3';
			const FILES = { files: true, folders: false };
			const FOLDERS = { files: false, folders: true };
			const BOTH = { files: true, folders: true };
			const tree = () => document.querySelector<HTMLElement>('[data-folder-tree]')!;
			const litUp = () =>
				[...document.querySelectorAll('[data-folder-tree] [data-highlighted]')].map((entry) =>
					entry.textContent!.trim()
				);
			/** What lights up: the folders in the tree, the tree itself, and the list of songs. */
			const targets = () => ({
				folders: litUp(),
				tree: tree().classList.contains('ring-2'),
				list: list().classList.contains('ring-2') || dropLine() !== null
			});
			const NOTHING = { folders: [], tree: false, list: false };

			/** The library with the pointer over the element, where the user drags or drops. */
			async function renderUnder(under: () => Element, options: RenderOptions = {}) {
				const view = renderLibrary({ folders: folderTree, startFolderId: 'jingles', ...options });
				await row(/Help!/);
				document.elementFromPoint = vi.fn(() => under());
				return view;
			}

			it.each([
				['files', FILES],
				['a folder', FOLDERS],
				['files and a folder', BOTH],
				['what is not known yet', null]
			])('lights up the folder under %s, and not the list', async (_name, dragged) => {
				const view = await renderUnder(() => button('Pop'));

				await view.rerender({ dragOver: { ...overTree, dragged } });

				expect(targets()).toEqual({ ...NOTHING, folders: ['Pop'] });
			});

			it.each([
				['a folder', FOLDERS, { ...NOTHING, tree: true }],
				['files', FILES, { ...NOTHING, folders: ['All media'] }],
				['files and a folder', BOTH, { ...NOTHING, folders: ['All media'], tree: true }],
				['what is not known yet', null, NOTHING],
				['what can not be read', { files: false, folders: false }, NOTHING]
			])(
				'shows where %s would go from the empty part of the tree',
				async (_name, dragged, expected) => {
					const view = await renderUnder(tree);

					await view.rerender({ dragOver: { ...overTree, dragged } });
					expect(targets()).toEqual(expected);

					await view.rerender({ dragOver: null });
					expect(targets()).toEqual(NOTHING);
				}
			);

			it('shows the target once the host knows what is dragged, without the pointer moving', async () => {
				const view = await renderUnder(tree);
				await view.rerender({ dragOver: { ...overTree, dragged: null } });

				await view.rerender({ dragOver: { ...overTree, dragged: FOLDERS } });

				expect(targets()).toEqual({ ...NOTHING, tree: true });
			});

			describe.each([
				['the "New folder" button', () => button('New folder')],
				['the gap around the "New folder" button', () => button('New folder').parentElement!]
			])('over %s, which counts as the empty part of the tree', (_spot, under) => {
				it.each([
					['a folder', FOLDERS, { ...NOTHING, tree: true }],
					['files', FILES, { ...NOTHING, folders: ['All media'] }],
					['files and a folder', BOTH, { ...NOTHING, folders: ['All media'], tree: true }],
					['what is not known yet', null, NOTHING]
				])('shows where %s would go, and not the list', async (_name, dragged, expected) => {
					const view = await renderUnder(under);

					await view.rerender({ dragOver: { ...overTree, dragged } });

					expect(targets()).toEqual(expected);
				});

				it('adds a dropped folder at the top level and loose files to All media, whatever folder is open', async () => {
					const { host, dropFiles } = await renderUnder(under, {
						checkAdd: vi.fn<LibraryHost['checkAdd']>(async () => ({
							folders: [popFolder],
							hasSubfolders: false,
							files: [],
							skipped: [],
							clashes: []
						}))
					});

					dropFiles({ paths: [popFolder, file], ...overTree });

					await vi.waitFor(() =>
						expect(host.add).toHaveBeenCalledExactlyOnceWith({
							paths: [popFolder, file],
							folderId: 'all-media',
							beforeEntryId: null,
							keepSubfolders: false,
							asFolders: true,
							folderLine: null,
							choices: []
						})
					);
					expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
				});
			});

			it('keeps the list as the target over the list', async () => {
				const view = await renderUnder(list);

				await view.rerender({ dragOver: { ...atLine(1), dragged: FOLDERS } });

				expect(targets()).toEqual({ ...NOTHING, list: true });
			});

			it('shows no target in the tree of another Library window', async () => {
				const view = await renderUnder(tree);
				const otherTree = document.createElement('ul');
				otherTree.dataset.folderTree = '';
				document.elementFromPoint = vi.fn(() => otherTree);

				await view.rerender({ dragOver: { ...overTree, dragged: BOTH } });

				expect(targets()).toEqual(NOTHING);
			});

			it('makes a dropped folder a subfolder of the folder under it, without a question when it has no subfolders', async () => {
				const { host, dropFiles } = await renderUnder(() => button('Pop'), {
					checkAdd: vi.fn<LibraryHost['checkAdd']>(async () => ({
						folders: [popFolder],
						hasSubfolders: false,
						files: [],
						skipped: [],
						clashes: []
					}))
				});

				dropFiles({ paths: [popFolder, file], ...overTree });

				await vi.waitFor(() =>
					expect(host.add).toHaveBeenCalledExactlyOnceWith({
						paths: [popFolder, file],
						folderId: 'pop',
						beforeEntryId: null,
						keepSubfolders: false,
						asFolders: true,
						folderLine: null,
						choices: []
					})
				);
				expect(host.checkAdd).toHaveBeenCalledExactlyOnceWith('pop', [popFolder, file]);
				expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			});

			it.each([
				['Pop', () => button('Pop'), 'pop', 'Add this folder to "Pop"?'],
				['the empty part', tree, 'all-media', 'Add this folder at the top level?']
			])(
				'asks about the subfolders of a folder dropped on %s, off at the start',
				async (_name, under, folderId, text) => {
					const { host, dropFiles } = await renderUnder(under, {
						checkAdd: vi.fn<LibraryHost['checkAdd']>(async () => ({
							folders: [showFolder],
							hasSubfolders: true,
							files: [],
							skipped: [],
							clashes: []
						}))
					});
					const request = {
						paths: [showFolder],
						folderId,
						beforeEntryId: null,
						folderLine: null,
						choices: []
					};

					dropFiles({ paths: [showFolder], ...overTree });
					await vi.waitFor(() => expect(dialog()).toHaveAccessibleName('Add a folder'));
					expect(dialog()).toHaveTextContent(text);
					expect(dialog()).toHaveTextContent(
						"If you don't keep the subfolders, their songs go into the folder you add."
					);
					const checkbox = screen.getByRole('checkbox', { name: 'Keep the subfolders as folders' });
					expect(checkbox).not.toBeChecked();
					await fireEvent.click(inDialog('Add'));
					expect(host.add).toHaveBeenLastCalledWith({
						...request,
						keepSubfolders: false,
						asFolders: true
					});

					dropFiles({ paths: [showFolder], ...overTree });
					await vi.waitFor(() => expect(dialog()).toBeInTheDocument());
					await fireEvent.click(screen.getByRole('checkbox'));
					await fireEvent.click(inDialog('Add'));
					expect(host.add).toHaveBeenLastCalledWith({
						...request,
						keepSubfolders: true,
						asFolders: true
					});

					dropFiles({ paths: [showFolder], ...overTree });
					await vi.waitFor(() => expect(dialog()).toBeInTheDocument());
					await fireEvent.click(inDialog('Cancel'));
					expect(host.add).toHaveBeenCalledTimes(2);
				}
			);

			it('asks about a taken name also when the subfolders are not kept, and when there are none', async () => {
				const check = {
					folders: [popFolder],
					files: [],
					skipped: [],
					clashes: [clash(popFolder, 'Pop')]
				};
				const checkAdd = vi
					.fn<LibraryHost['checkAdd']>()
					.mockResolvedValueOnce({ ...check, hasSubfolders: false })
					.mockResolvedValueOnce({ ...check, hasSubfolders: true })
					.mockResolvedValue({ ...check, hasSubfolders: false });
				const { host, dropFiles } = await renderUnder(tree, { checkAdd });
				const request = {
					paths: [popFolder],
					folderId: 'all-media',
					beforeEntryId: null,
					keepSubfolders: false,
					asFolders: true
				};

				dropFiles({ paths: [popFolder], ...overTree });
				await vi.waitFor(() => expect(dialog()).toHaveAccessibleName('This name is taken'));
				await fireEvent.click(inDialog('Merge'));
				expect(host.add).toHaveBeenLastCalledWith({
					...request,
					folderLine: null,
					choices: [{ path: popFolder, choice: { kind: 'merge' } }]
				});

				dropFiles({ paths: [popFolder], ...overTree });
				await vi.waitFor(() => expect(dialog()).toHaveAccessibleName('Add a folder'));
				await fireEvent.click(inDialog('Add'));
				await vi.waitFor(() => expect(dialog()).toHaveAccessibleName('This name is taken'));
				await fireEvent.click(inDialog('Use "Pop (1)"'));
				expect(host.add).toHaveBeenLastCalledWith({
					...request,
					folderLine: null,
					choices: [{ path: popFolder, choice: { kind: 'name', name: 'Pop (1)' } }]
				});

				dropFiles({ paths: [popFolder], ...overTree });
				await vi.waitFor(() => expect(dialog()).toBeInTheDocument());
				await fireEvent.click(inDialog('Cancel'));
				expect(host.add).toHaveBeenCalledTimes(2);
			});

			it('adds loose files from the empty part of the tree to All media, whatever folder is open', async () => {
				const { host, dropFiles } = await renderUnder(tree);

				dropFiles({ paths: [file], ...overTree });

				await vi.waitFor(() =>
					expect(host.add).toHaveBeenCalledExactlyOnceWith(
						expect.objectContaining({ paths: [file], folderId: 'all-media', choices: [] })
					)
				);
				expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			});

			it('still asks to add the songs of a folder on "All media", and in the list', async () => {
				const checkAdd = vi.fn<LibraryHost['checkAdd']>(async () => ({
					folders: [popFolder],
					hasSubfolders: false,
					files: [],
					skipped: [],
					clashes: [clash(popFolder, 'Pop')]
				}));
				const { host, dropFiles } = await renderUnder(() => button('All media'), { checkAdd });
				const request = {
					paths: [popFolder],
					beforeEntryId: null,
					keepSubfolders: false,
					asFolders: false,
					folderLine: null,
					choices: []
				};

				dropFiles({ paths: [popFolder], ...overTree });
				await vi.waitFor(() =>
					expect(dialog()).toHaveTextContent('Add the songs of this folder to "All media"?')
				);
				await fireEvent.click(inDialog('Add'));
				expect(host.add).toHaveBeenLastCalledWith({ ...request, folderId: 'all-media' });

				document.elementFromPoint = vi.fn(() => list());
				dropFiles({ paths: [popFolder], ...atLine(8) });
				await vi.waitFor(() =>
					expect(dialog()).toHaveTextContent('Add the songs of this folder to "Jingles"?')
				);
				await fireEvent.click(inDialog('Add'));
				expect(host.add).toHaveBeenLastCalledWith({ ...request, folderId: 'jingles' });
			});
		});

		describe('dragging', () => {
			it('moves songs to a folder in the tree, which lights up, and adds them with Ctrl', async () => {
				const { host } = renderLibrary({ folders: folderTree, startFolderId: 'pop' });
				await row(/Help!/);
				const pointer = dragBy('[data-song-row]');
				pointer.start(onRow(1));
				document.elementFromPoint = vi.fn(() => button('Show'));

				pointer.move(overTree);
				await tick();
				expect(treeRow('Show')).toHaveAttribute('data-highlighted');
				pointer.end(overTree);
				await tick();

				expect(treeRow('Show')).not.toHaveAttribute('data-highlighted');
				expect(host.moveTo).toHaveBeenCalledExactlyOnceWith('pop', [2], 'show', null);

				document.elementFromPoint = vi.fn(() => list());
				pointer.start(onRow(0));
				document.elementFromPoint = vi.fn(() => button('Show'));
				pointer.move(overTree);
				pointer.end(overTree, { ctrlKey: true });
				expect(host.addTo).toHaveBeenCalledExactlyOnceWith('pop', [1], 'show', null);
			});

			it('refuses songs on All media in the tree, and the songs of a folder in the list of All media', async () => {
				const { host } = renderLibrary({ folders: folderTree, startFolderId: 'pop' });
				await row(/Help!/);
				const pointer = dragBy('[data-song-row]');
				pointer.start(onRow(1));
				document.elementFromPoint = vi.fn(() => button('All media'));

				pointer.move(overTree);
				await tick();
				expect(treeRow('All media')).not.toHaveAttribute('data-highlighted');
				pointer.end(overTree);

				expect(host.moveTo).not.toHaveBeenCalled();
				expect(host.addTo).not.toHaveBeenCalled();
			});

			it('adds files from the file manager to the bottom of a folder in the tree, or of All media', async () => {
				const { host, dropFiles } = renderLibrary({ folders: folderTree });
				await row(/Help!/);

				document.elementFromPoint = vi.fn(() => button('Pop'));
				dropFiles({ paths: ['/music/a.mp3'], ...overTree });
				await vi.waitFor(() =>
					expect(host.add).toHaveBeenLastCalledWith(
						expect.objectContaining({ folderId: 'pop', beforeEntryId: null })
					)
				);
				document.elementFromPoint = vi.fn(() => button('All media'));
				dropFiles({ paths: ['/music/b.mp3'], ...overTree });
				await vi.waitFor(() =>
					expect(host.add).toHaveBeenLastCalledWith(
						expect.objectContaining({ folderId: 'all-media', beforeEntryId: null })
					)
				);
			});

			it('drags songs to the line in another Library window', async () => {
				const from = renderLibrary({ folders: folderTree, total: 10, first: [] });
				await screen.findByText('Song 0');
				const pointer = dragBy('[data-song-row]');
				const to = renderLibrary({
					folders: folderTree,
					startFolderId: 'pop',
					total: 10,
					first: []
				});
				await vi.waitFor(() => expect(screen.getAllByText('Song 0')).toHaveLength(2));
				const otherList = to.container.querySelector<HTMLElement>('[data-library-list]')!;

				pointer.start(onRow(1));
				document.elementFromPoint = vi.fn(() => otherList);
				pointer.move(atLine(3));
				await tick();
				expect(to.container.querySelector('[data-drop-line]')).toHaveStyle({
					top: `${3 * ROW_HEIGHT}px`
				});
				expect(from.container.querySelector('[data-drop-line]')).toBeNull();
				pointer.end(atLine(3));
				await tick();

				expect(to.container.querySelector('[data-drop-line]')).toBeNull();
				expect(from.host.moveTo).toHaveBeenCalledExactlyOnceWith('all-media', [2], 'pop', 3);
				expect(to.host.moveTo).not.toHaveBeenCalled();
			});

			/** Where a folder is grabbed, and where it is dragged to. */
			const grabbed: Position = { x: 1, y: 1 };
			const over: Position = { x: 1, y: 100 };
			const pointAt = (grabbedElement: () => Element, overElement: () => Element) => {
				document.elementFromPoint = vi.fn((_x: number, y: number) =>
					y === grabbed.y ? grabbedElement() : overElement()
				);
			};

			it('drags a folder into another folder, and never into a folder of its own', async () => {
				const { host } = renderLibrary({ folders: folderTree });
				await fireEvent.click(button('Show the subfolders of Show'));
				const pointer = dragBy('[data-folder-row]');
				pointAt(
					() => button('Show'),
					() => button('Jingles')
				);
				pointer.start(grabbed);

				pointer.move(over);
				await tick();
				expect(treeRow('Jingles')).not.toHaveAttribute('data-highlighted');
				pointAt(
					() => button('Show'),
					() => button('Pop')
				);
				pointer.move(over);
				await tick();
				expect(treeRow('Pop')).toHaveAttribute('data-highlighted');
				pointer.end(over);

				expect(host.moveFolder).toHaveBeenCalledExactlyOnceWith('show', 'pop', null, 'refuse');
			});

			describe('the keys while a folder is dragged', () => {
				const KEYS = [
					['Ctrl+A', { key: 'a', ctrlKey: true }],
					['Ctrl+Z', { key: 'z', ctrlKey: true }],
					['Down', { key: 'ArrowDown' }],
					['Alt+Down', { key: 'ArrowDown', altKey: true }]
				] as const;
				const pressedNames = () =>
					screen
						.queryAllByRole('button', { pressed: true })
						.map((pressed) => pressed.textContent!.trim());

				/** Song 3 is selected, and the folder Show is dragged over Pop. */
				async function startFolderDrag() {
					const view = renderLibrary({
						folders: folderTree,
						total: 10,
						first: [],
						canUndoSort: true
					});
					await fireEvent.click(await screen.findByRole('button', { name: 'Song 3' }));
					const pointer = dragBy('[data-folder-row]');
					pointAt(
						() => button('Show'),
						() => button('Pop')
					);
					pointer.start(grabbed);
					pointer.move(over);
					await tick();
					return { ...view, pointer };
				}

				it.each(KEYS)('leaves %s alone until the drop', async (_name, key) => {
					const { host, pointer } = await startFolderDrag();

					await fireEvent.keyDown(document.body, key);

					await tick();
					expect(pressedNames()).toEqual(['Song 3']);
					expect(host.moveByKeys).not.toHaveBeenCalled();
					expect(host.undoSort).not.toHaveBeenCalled();
					pointer.end(over);
				});

				it.each([
					['Ctrl+A', { key: 'a', ctrlKey: true }],
					['Cmd+A', { key: 'a', metaKey: true }]
				] as const)('keeps %s from selecting the text of the page', async (_name, key) => {
					const { pointer } = await startFolderDrag();

					expect(await fireEvent.keyDown(document.body, key)).toBe(false);
					pointer.end(over);
				});

				it('keeps the keys that scroll from scrolling the list under the dragged folder', async () => {
					const { pointer } = await startFolderDrag();

					expect(await fireEvent.keyDown(document.body, { key: 'PageDown' })).toBe(false);
					expect(await fireEvent.keyDown(document.body, { key: 'Tab' })).toBe(true);
					pointer.end(over);
				});

				it('takes the keys again right after the drop', async () => {
					const { pointer } = await startFolderDrag();
					pointer.end(over);

					await fireEvent.keyDown(document.body, { key: 'a', ctrlKey: true });

					await vi.waitFor(() => expect(pressedNames()).toHaveLength(10));
				});
			});

			it.each([
				['below the folders', () => document.querySelector('[data-folder-tree]')!],
				['on the "New folder" button', () => button('New folder')],
				['next to the "New folder" button', () => button('New folder').parentElement!]
			])('drags a folder to the top level by letting it go %s', async (_spot, under) => {
				const { host } = renderLibrary({ folders: folderTree });
				await fireEvent.click(button('Show the subfolders of Show'));
				const pointer = dragBy('[data-folder-row]');
				pointAt(() => button('Jingles'), under);
				pointer.start(grabbed);

				pointer.move(over);
				await tick();
				expect(document.querySelector('[data-folder-tree]')).toHaveClass('ring-2');
				pointer.end(over);

				expect(host.moveFolder).toHaveBeenCalledExactlyOnceWith('jingles', null, null, 'refuse');
			});

			it('puts no song in a folder when it is let go on the "New folder" button', async () => {
				const { host } = renderLibrary({ folders: folderTree, startFolderId: 'jingles' });
				await screen.findByRole('button', { name: /Help!/ });
				const pointer = dragBy('[data-song-row]');
				document.elementFromPoint = vi.fn(() => button('New folder'));
				pointer.start(onRow(0));

				pointer.move(overTree);
				await tick();
				expect(document.querySelector('[data-highlighted]')).toBeNull();
				expect(document.querySelector('[data-folder-tree]')).not.toHaveClass('ring-2');
				pointer.end(overTree);

				expect(host.moveTo).not.toHaveBeenCalled();
				expect(host.addTo).not.toHaveBeenCalled();
			});
		});
	});
});
