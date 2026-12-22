import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import FolderNameDialog from './FolderNameDialog.svelte';
import Question from './Question.svelte';

describe('Question', () => {
	function renderQuestion(checkboxLabel?: string) {
		const merge = vi.fn();
		const number = vi.fn();
		const oncancel = vi.fn();
		render(Question, {
			title: 'Folder name taken',
			text: 'A folder named "Pop" is already there.',
			note: "Merging can't be undone.",
			checkboxLabel,
			answers: [
				{ label: 'Merge', onselect: merge },
				{ label: 'Use "Pop (1)"', onselect: number }
			],
			oncancel
		});
		return { merge, number, oncancel };
	}

	it('asks with its text and note, and gives the answer with the checkbox, which starts off', async () => {
		const { merge, number } = renderQuestion('Do this for the others too');

		expect(screen.getByRole('dialog', { name: 'Folder name taken' })).toHaveTextContent(
			'A folder named "Pop" is already there.'
		);
		expect(screen.getByText("Merging can't be undone.")).toBeInTheDocument();
		const checkbox = screen.getByRole('checkbox', { name: 'Do this for the others too' });
		expect(checkbox).not.toBeChecked();
		await fireEvent.click(screen.getByRole('button', { name: 'Use "Pop (1)"' }));
		expect(number).toHaveBeenCalledExactlyOnceWith(false);

		await fireEvent.click(checkbox);
		await fireEvent.click(screen.getByRole('button', { name: 'Merge' }));
		expect(merge).toHaveBeenCalledExactlyOnceWith(true);
	});

	it('shows the note for a ticked checkbox in place of the other, in the room of both, so the checkbox stays put', async () => {
		render(Question, {
			title: 'Delete from device',
			text: 'Delete the file of 1 song from this device?',
			note: 'They go to the trash.',
			checkedNote: "They are deleted for good. This can't be undone.",
			checkboxLabel: 'Delete permanently',
			answers: [{ label: 'Delete', onselect: vi.fn() }],
			oncancel: vi.fn()
		});
		const note = screen.getByText('They go to the trash.');
		const checkedNote = screen.getByText("They are deleted for good. This can't be undone.");
		expect(note.parentElement).toBe(checkedNote.parentElement);
		expect(note.parentElement).toHaveClass('grid');
		for (const paragraph of [note, checkedNote]) {
			expect(paragraph).toHaveClass('col-start-1', 'row-start-1');
		}
		expect(note).not.toHaveClass('invisible');
		expect(checkedNote).toHaveClass('invisible');

		await fireEvent.click(screen.getByRole('checkbox', { name: 'Delete permanently' }));

		expect(note).toHaveClass('invisible');
		expect(checkedNote).not.toHaveClass('invisible');
	});

	it('has no checkbox when it has nothing to tick', () => {
		renderQuestion();

		expect(screen.queryByRole('checkbox')).not.toBeInTheDocument();
	});

	it('is cancelled with its button, which has the focus, and with Escape', async () => {
		const { oncancel, merge } = renderQuestion();
		const cancel = screen.getByRole('button', { name: 'Cancel' });

		expect(cancel).toHaveFocus();
		await fireEvent.click(cancel);
		await fireEvent.keyDown(window, { key: 'Escape' });

		expect(oncancel).toHaveBeenCalledTimes(2);
		expect(merge).not.toHaveBeenCalled();
	});
});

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
