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
