import { describe, it, expect, vi, afterEach, beforeEach } from 'vitest';
import { render, fireEvent, within } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';

vi.mock('@fortawesome/svelte-fontawesome', () => ({
	FontAwesomeIcon: vi.fn()
}));

import Modal from './Modal.svelte';

const childrenSnippet = createRawSnippet(() => ({ render: () => '<span>modal body</span>' }));
const actionsSnippet = createRawSnippet(() => ({ render: () => '<button>OK</button>' }));

describe('Modal', () => {
	it('renders the title', () => {
		const { getByText } = render(Modal, {
			title: 'Settings',
			onClose: vi.fn(),
			children: childrenSnippet
		});
		expect(getByText('Settings')).toBeTruthy();
	});

	it('renders children snippet', () => {
		const { getByText } = render(Modal, {
			title: 'T',
			onClose: vi.fn(),
			children: childrenSnippet
		});
		expect(getByText('modal body')).toBeTruthy();
	});

	it('calls onClose when close button clicked', async () => {
		const onClose = vi.fn();
		const { getByTitle } = render(Modal, { title: 'T', onClose, children: childrenSnippet });
		await fireEvent.click(getByTitle('Close'));
		expect(onClose).toHaveBeenCalledOnce();
	});

	it('calls onClose on Escape key', async () => {
		const onClose = vi.fn();
		render(Modal, { title: 'T', onClose, children: childrenSnippet });
		await fireEvent.keyDown(window, { key: 'Escape' });
		expect(onClose).toHaveBeenCalledOnce();
	});

	it('renders eyebrow when provided', () => {
		const { getByText } = render(Modal, {
			title: 'T',
			eyebrow: 'SETTINGS',
			onClose: vi.fn(),
			children: childrenSnippet
		});
		expect(getByText('SETTINGS')).toBeTruthy();
	});

	it('renders actions snippet when provided', () => {
		const { getByText } = render(Modal, {
			title: 'T',
			onClose: vi.fn(),
			children: childrenSnippet,
			actions: actionsSnippet
		});
		expect(getByText('OK')).toBeTruthy();
	});

	it('does not call onClose for non-Escape key', async () => {
		const onClose = vi.fn();
		render(Modal, { title: 'T', onClose, children: childrenSnippet });
		await fireEvent.keyDown(window, { key: 'Enter' });
		expect(onClose).not.toHaveBeenCalled();
	});
});

const body = (html: string) => createRawSnippet(() => ({ render: () => `<div>${html}</div>` }));

/** Whether the dialog took the key itself. A key it leaves alone moves the focus in the browser. */
const pressTab = async (shiftKey = false) =>
	!(await fireEvent.keyDown(document.activeElement ?? document.body, { key: 'Tab', shiftKey }));

function renderDialog() {
	const rendered = render(Modal, {
		title: 'Encoder',
		onClose: vi.fn(),
		children: body('<input aria-label="Name" /><input aria-label="Host" />'),
		actions: body('<button>Cancel</button><button>Save</button>')
	});
	const dialog = within(rendered.baseElement);
	return {
		...rendered,
		close: dialog.getByRole('button', { name: 'Close' }),
		name: dialog.getByRole('textbox', { name: 'Name' }),
		cancel: dialog.getByRole('button', { name: 'Cancel' }),
		save: dialog.getByRole<HTMLButtonElement>('button', { name: 'Save' })
	};
}

describe('the focus of a Modal', () => {
	let outside: HTMLButtonElement;

	beforeEach(() => {
		outside = document.createElement('button');
		document.body.append(outside);
		outside.focus();
	});

	afterEach(() => outside.remove());

	it('goes to the first control below the title when the dialog opens', () => {
		const { name } = renderDialog();

		expect(name).toHaveFocus();
	});

	it('goes to the close button when the dialog has no other control', () => {
		const { getByRole } = render(Modal, {
			title: 'T',
			onClose: vi.fn(),
			children: childrenSnippet
		});

		expect(getByRole('button', { name: 'Close' })).toHaveFocus();
	});

	it('goes from the last control to the first with Tab', async () => {
		const { close, save } = renderDialog();
		save.focus();

		expect(await pressTab()).toBe(true);
		expect(close).toHaveFocus();
	});

	it('goes from the first control to the last with Shift+Tab', async () => {
		const { close, save } = renderDialog();
		close.focus();

		expect(await pressTab(true)).toBe(true);
		expect(save).toHaveFocus();
	});

	it('knows Shift+Tab by the place of the key, where the browser does not name it', async () => {
		const { close, save } = renderDialog();
		close.focus();

		await fireEvent.keyDown(close, { key: 'Unidentified', code: 'Tab', shiftKey: true });

		expect(save).toHaveFocus();
	});

	it('leaves the steps between those to the browser', async () => {
		const { cancel } = renderDialog();
		cancel.focus();

		expect(await pressTab()).toBe(false);
		expect(await pressTab(true)).toBe(false);
	});

	it('goes round before a control at the end that is disabled', async () => {
		const { close, cancel, save } = renderDialog();
		save.disabled = true;
		cancel.focus();

		expect(await pressTab()).toBe(true);
		expect(close).toHaveFocus();
	});

	it.each(['hidden', 'inert'])(
		'goes round before a control at the end that is %s',
		async (state) => {
			const { close, cancel, save } = renderDialog();
			save.setAttribute(state, '');
			cancel.focus();

			expect(await pressTab()).toBe(true);
			expect(close).toHaveFocus();
		}
	);

	it('comes into the dialog with Tab and Shift+Tab from outside it', async () => {
		const { close, save } = renderDialog();

		outside.focus();
		expect(await pressTab()).toBe(true);
		expect(close).toHaveFocus();

		outside.focus();
		expect(await pressTab(true)).toBe(true);
		expect(save).toHaveFocus();
	});

	it('goes round in the top dialog only', async () => {
		renderDialog();
		const top = render(Modal, {
			title: 'No keychain',
			onClose: vi.fn(),
			children: body('<button>Keep it</button>')
		});

		outside.focus();
		await pressTab();

		expect(top.getAllByRole('button', { name: 'Close' })[1]).toHaveFocus();
	});

	it('goes back to what had it when the dialog closes', () => {
		const { unmount } = renderDialog();

		unmount();

		expect(outside).toHaveFocus();
	});

	it('stays where the user has put it by the time the dialog closes', () => {
		const { unmount } = renderDialog();
		const elsewhere = document.createElement('input');
		document.body.append(elsewhere);
		elsewhere.focus();

		unmount();

		expect(elsewhere).toHaveFocus();
		elsewhere.remove();
	});

	it('goes to the dialog below when what had it can no longer take it', () => {
		const below = renderDialog();
		below.save.focus();
		const top = render(Modal, { title: 'T', onClose: vi.fn(), children: childrenSnippet });
		below.save.disabled = true;

		top.unmount();

		expect(below.close.closest('[role="dialog"]')).toHaveFocus();
	});

	it('is not taken away by a press beside the dialog', async () => {
		const { baseElement, save } = renderDialog();
		const backdrop = baseElement.querySelector<HTMLElement>('[data-modal]')!;

		expect(await fireEvent.mouseDown(backdrop)).toBe(false);
		expect(await fireEvent.mouseDown(save)).toBe(true);
	});
});
