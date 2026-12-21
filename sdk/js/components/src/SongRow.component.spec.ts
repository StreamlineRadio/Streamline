import { fireEvent, render, screen } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import { describe, expect, it, vi } from 'vitest';
import SongRow from './SongRow.svelte';

function renderRow(extra: Record<string, unknown> = {}) {
	const onactivate = vi.fn();
	const { rerender } = render(SongRow, {
		title: '/music/help.mp3',
		onactivate,
		children: createRawSnippet(() => ({ render: () => '<span>Help!</span>' })),
		...extra
	});
	return { row: screen.getByRole('button', { name: 'Help!' }), onactivate, rerender };
}

describe('SongRow', () => {
	it('shows what the list puts in it, with the title as a tooltip', () => {
		const { row } = renderRow();

		expect(row).toHaveTextContent('Help!');
		expect(row).toHaveAttribute('title', '/music/help.mp3');
	});

	it('activates the song on a double-click, not on a click', async () => {
		const { row, onactivate } = renderRow();

		await fireEvent.click(row);
		expect(onactivate).not.toHaveBeenCalled();

		await fireEvent.dblClick(row);
		expect(onactivate).toHaveBeenCalledOnce();
	});

	it('activates the focused song with Enter, and with no other key', async () => {
		const { row, onactivate } = renderRow();

		await fireEvent.keyDown(row, { key: ' ' });
		expect(onactivate).not.toHaveBeenCalled();

		await fireEvent.keyDown(row, { key: 'Enter' });
		expect(onactivate).toHaveBeenCalledOnce();
	});

	it('activates once while Enter is held down', async () => {
		const { row, onactivate } = renderRow();

		await fireEvent.keyDown(row, { key: 'Enter' });
		await fireEvent.keyDown(row, { key: 'Enter', repeat: true });

		expect(onactivate).toHaveBeenCalledOnce();
	});

	it('says whether it is selected, and only when it can be', () => {
		const { row } = renderRow();
		expect(row).not.toHaveAttribute('aria-pressed');
	});

	it('shows that it is selected to everyone, not by colour alone', () => {
		const { row } = renderRow({ selected: true });

		expect(row).toHaveAttribute('aria-pressed', 'true');
	});

	it('shows that it is not selected', () => {
		const { row } = renderRow({ selected: false });

		expect(row).toHaveAttribute('aria-pressed', 'false');
	});

	it('looks quieter when it is selected in a list that is not in focus, and still says it is selected', () => {
		const { row } = renderRow({ selected: true, inFocus: false });

		expect(row).toHaveAttribute('aria-pressed', 'true');
		expect(row).toHaveClass('ring-1', 'ring-primary-400/70');
		expect(row).not.toHaveClass('ring-secondary-600');
	});

	it('looks the same in and out of focus when it is not selected', async () => {
		const { row, rerender } = renderRow({ selected: false });
		const inFocus = row.className;

		await rerender({ inFocus: false });

		expect(row.className).toBe(inFocus);
	});

	it('passes the click, with the keys held, to whoever selects', async () => {
		const onselect = vi.fn();
		const { row } = renderRow({ onselect });

		await fireEvent.click(row, { ctrlKey: true, shiftKey: true });

		expect(onselect).toHaveBeenCalledOnce();
		expect(onselect.mock.calls[0][0]).toMatchObject({ ctrlKey: true, shiftKey: true });
	});

	it('asks for the menu at the pointer on a right click, instead of the system menu', async () => {
		const onmenu = vi.fn();
		const { row } = renderRow({ onmenu });

		const notCancelled = await fireEvent.contextMenu(row, { clientX: 30, clientY: 50 });

		expect(onmenu).toHaveBeenCalledExactlyOnceWith({ x: 30, y: 50 });
		expect(notCancelled).toBe(false);
	});

	it('leaves the system menu alone when nobody asks for one', async () => {
		const { row } = renderRow();

		expect(await fireEvent.contextMenu(row)).toBe(true);
	});

	it('asks for the menu below the row with the menu key and with Shift and F10', async () => {
		const onmenu = vi.fn();
		const { row } = renderRow({ onmenu });
		vi.spyOn(row, 'getBoundingClientRect').mockReturnValue({
			left: 10,
			bottom: 90,
			top: 50,
			right: 210,
			width: 200,
			height: 40,
			x: 10,
			y: 50,
			toJSON: () => ({})
		});

		await fireEvent.keyDown(row, { key: 'ContextMenu' });
		await fireEvent.keyDown(row, { key: 'F10', shiftKey: true });
		await fireEvent.keyDown(row, { key: 'F10' });

		expect(onmenu).toHaveBeenCalledTimes(2);
		expect(onmenu).toHaveBeenNthCalledWith(1, { x: 18, y: 90 });
		expect(onmenu).toHaveBeenNthCalledWith(2, { x: 18, y: 90 });
	});

	it('marks itself as a row of a song, for what drags rows', () => {
		const { row } = renderRow();

		expect(row).toHaveAttribute('data-song-row');
	});
});
