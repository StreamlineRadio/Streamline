import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import FolderNameDialog from './FolderNameDialog.svelte';

describe('FolderNameDialog', () => {
	function renderDialog(error: { text: string; newName?: string } | null = null) {
		const onsubmit = vi.fn();
		const onusenumbered = vi.fn();
		const oncancel = vi.fn();
		const rendered = render(FolderNameDialog, {
			title: 'Rename folder',
			name: 'Pop',
			submitLabel: 'Rename',
			error,
			onsubmit,
			onusenumbered,
			oncancel
		});
		return { ...rendered, onsubmit, onusenumbered, oncancel };
	}

	const nameBox = () => screen.getByRole('textbox', { name: 'Name' });

	it('starts with the name selected, and gives the name typed with the button or Enter', async () => {
		const { onsubmit } = renderDialog();

		expect(nameBox()).toHaveValue('Pop');
		expect(nameBox()).toHaveFocus();
		await fireEvent.input(nameBox(), { target: { value: 'Rock' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Rename' }));
		await fireEvent.submit(nameBox().closest('form')!);

		expect(onsubmit.mock.calls).toEqual([['Rock'], ['Rock']]);
	});

	it('gives nothing while the name is blank', async () => {
		const { onsubmit } = renderDialog();

		await fireEvent.input(nameBox(), { target: { value: '   ' } });
		await fireEvent.submit(nameBox().closest('form')!);

		expect(screen.getByRole('button', { name: 'Rename' })).toBeDisabled();
		expect(onsubmit).not.toHaveBeenCalled();
	});

	it('says why the name is refused, with a button for the free numbered name, in a place kept for it', async () => {
		const { rerender, onusenumbered } = renderDialog();
		const place = document.querySelector('[data-name-error]')!;
		const classes = place.className;

		await rerender({
			error: { text: 'A folder named "Pop" is already there.', newName: 'Pop (1)' }
		});

		expect(document.querySelector('[data-name-error]')).toBe(place);
		expect(place.className).toBe(classes);
		expect(place).toHaveTextContent('A folder named "Pop" is already there.');
		await fireEvent.click(screen.getByRole('button', { name: 'Use "Pop (1)"' }));
		expect(onusenumbered).toHaveBeenCalledExactlyOnceWith('Pop (1)');
	});

	it('lets the text of the error be selected', async () => {
		const { rerender } = renderDialog();

		await rerender({ error: { text: 'A folder named "Pop" is already there.' } });

		expect(screen.getByText('A folder named "Pop" is already there.')).toHaveClass('select-text');
	});

	it('takes no more than a folder name holds', () => {
		renderDialog();

		expect(nameBox()).toHaveAttribute('maxlength', '255');
	});
});
