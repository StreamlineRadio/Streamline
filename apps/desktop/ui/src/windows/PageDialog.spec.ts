import { Modal } from '@streamline/components';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { PageInDialog } from './page-in-dialog';
import PageDialog from './PageDialog.svelte';

describe('PageDialog', () => {
	let inDialog: PageInDialog;
	const onclose = vi.fn();
	const page = () => screen.getByTitle('page');
	const settled = () => new Promise((resolve) => setTimeout(resolve, 0));

	beforeEach(() => {
		onclose.mockReset();
		const content = createRawSnippet<[PageInDialog]>((ofPage) => ({
			render: () => {
				inDialog = ofPage();
				return '<iframe title="page"></iframe>';
			}
		}));
		render(PageDialog, {
			title: 'Jingles: Rename',
			windowTitle: 'Jingles: Rename',
			page: { height: 160, content },
			onclose
		});
	});

	it('gives the page the keyboard, which stays there', async () => {
		expect(screen.getByRole('group', { name: 'Jingles: Rename' })).toHaveFocus();

		inDialog.focusPage();
		await settled();

		expect(page()).toHaveFocus();
	});

	it('leaves the keyboard where the user has put it since', async () => {
		screen.getByRole('button', { name: 'Close' }).focus();

		inDialog.focusPage();
		await settled();

		expect(screen.getByRole('button', { name: 'Close' })).toHaveFocus();
	});

	it('asks before it closes on something unsaved, and not without a page', async () => {
		inDialog.setUnsaved(true);
		inDialog.close();
		await settled();
		expect(screen.getByRole('dialog', { name: 'Not everything is saved' })).toBeInTheDocument();
		expect(onclose).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByRole('button', { name: 'Keep editing' }));

		inDialog.setMissing(true);
		inDialog.close();

		expect(onclose).toHaveBeenCalledOnce();
	});

	it('closes on something unsaved once the user says so, and a second Escape answers no', async () => {
		const question = () => screen.queryByRole('dialog', { name: 'Not everything is saved' });
		inDialog.setUnsaved(true);

		await fireEvent.keyDown(window, { key: 'Escape' });
		expect(question()).toHaveTextContent('Jingles: Rename');
		await fireEvent.keyDown(window, { key: 'Escape' });
		expect(question()).not.toBeInTheDocument();
		expect(onclose).not.toHaveBeenCalled();

		await fireEvent.keyDown(window, { key: 'Escape' });
		await fireEvent.click(screen.getByRole('button', { name: 'Close anyway' }));
		expect(onclose).toHaveBeenCalledOnce();
	});

	it('gives the focus back to that question when the page takes it', async () => {
		inDialog.setUnsaved(true);
		await fireEvent.click(screen.getByRole('button', { name: 'Close' }));
		const keepEditing = screen.getByRole('button', { name: 'Keep editing' });
		expect(keepEditing).toHaveFocus();

		page().focus();
		await settled();

		expect(keepEditing).toHaveFocus();
	});

	it('goes round with Tab, as the page is its end', async () => {
		const close = screen.getByRole('button', { name: 'Close' });
		const afterPage = screen.getByRole('group').nextElementSibling!;

		await fireEvent.focus(afterPage);
		expect(close).toHaveFocus();

		// Only the browser can go back to the last control in the page, and it goes from the focus.
		expect(await fireEvent.keyDown(close, { key: 'Tab', shiftKey: true })).toBe(true);
		expect(afterPage).toHaveFocus();
	});

	it('puts no question over a dialog that covers it, when its page asks to close then', async () => {
		render(Modal, {
			title: 'Quit',
			onClose: vi.fn(),
			children: createRawSnippet(() => ({ render: () => '<button>Cancel</button>' }))
		});
		inDialog.setUnsaved(true);

		inDialog.close();
		await settled();

		expect(screen.queryByRole('dialog', { name: 'Not everything is saved' })).toBeNull();
		expect(onclose).not.toHaveBeenCalled();
	});
});
