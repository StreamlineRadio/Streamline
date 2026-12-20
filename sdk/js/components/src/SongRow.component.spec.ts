import { fireEvent, render, screen } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import { describe, expect, it, vi } from 'vitest';
import SongRow from './SongRow.svelte';

function renderRow() {
	const onactivate = vi.fn();
	render(SongRow, {
		title: '/music/help.mp3',
		onactivate,
		children: createRawSnippet(() => ({ render: () => '<span>Help!</span>' }))
	});
	return { row: screen.getByRole('button', { name: 'Help!' }), onactivate };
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
});
