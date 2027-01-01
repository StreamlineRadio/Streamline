import { describe, it, expect, vi, afterEach, beforeEach, onTestFinished } from 'vitest';
import { render, fireEvent, within } from '@testing-library/svelte';
import { createRawSnippet, mount, unmount, type ComponentProps } from 'svelte';

vi.mock('@fortawesome/svelte-fontawesome', () => ({
	FontAwesomeIcon: vi.fn()
}));

import Modal from './Modal.svelte';
import { WINDOW_DIALOGS, type WindowDialogs } from './window-dialogs';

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

	it('stays open for an Escape that something in it had a use for, such as a menu', async () => {
		const onClose = vi.fn();
		const { getByRole } = render(Modal, {
			title: 'T',
			onClose,
			children: childrenSnippet,
			actions: actionsSnippet
		});
		const button = getByRole('button', { name: 'OK' });
		button.addEventListener('keydown', (event) => event.preventDefault(), { once: true });

		await fireEvent.keyDown(button, { key: 'Escape' });
		expect(onClose).not.toHaveBeenCalled();

		await fireEvent.keyDown(button, { key: 'Escape' });
		expect(onClose).toHaveBeenCalledOnce();
	});

	it('stays open for a held Escape and for the rest of a double-click, which were for the one before it', async () => {
		const onClose = vi.fn();
		const { getByTitle } = render(Modal, { title: 'T', onClose, children: childrenSnippet });

		expect(await fireEvent.keyDown(window, { key: 'Escape', repeat: true })).toBe(false);
		await fireEvent.click(getByTitle('Close'), { detail: 2 });
		expect(onClose).not.toHaveBeenCalled();

		await fireEvent.click(getByTitle('Close'), { detail: 1 });
		expect(onClose).toHaveBeenCalledOnce();
	});

	it('says that the Escape was for it, so what is around a page of a plugin leaves it alone', async () => {
		render(Modal, { title: 'T', onClose: vi.fn(), children: childrenSnippet });

		expect(await fireEvent.keyDown(window, { key: 'Escape' })).toBe(false);
		expect(await fireEvent.keyDown(window, { key: 'Enter' })).toBe(true);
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

	it('cuts a long eyebrow off on one line, and tells all of it in a tooltip', () => {
		const eyebrow = 'W'.repeat(100);
		const { getByText } = render(Modal, {
			title: 'T',
			eyebrow,
			onClose: vi.fn(),
			children: childrenSnippet
		});
		expect(getByText(eyebrow).classList).toContain('truncate');
		expect(getByText(eyebrow).title).toBe(eyebrow);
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
	const dialog = within(within(rendered.container).getByRole('dialog'));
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

	it('goes round before a control at the end that nobody sees', async () => {
		// jsdom has no layout, and so doesn't have this.
		HTMLElement.prototype.checkVisibility = function (this: HTMLElement) {
			return getComputedStyle(this).visibility === 'visible';
		};
		onTestFinished(() => void Reflect.deleteProperty(HTMLElement.prototype, 'checkVisibility'));
		const { close, cancel, save } = renderDialog();
		save.style.visibility = 'hidden';
		cancel.focus();

		expect(await pressTab()).toBe(true);
		expect(close).toHaveFocus();
		expect(await pressTab(true)).toBe(true);
		expect(cancel).toHaveFocus();
	});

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

describe('Modals that cover the page, on each other', () => {
	const dialogOf = (control: HTMLElement) => control.closest('[role="dialog"]');
	const over = () =>
		render(Modal, { title: 'Quit', onClose: vi.fn(), children: body('<button>Quit</button>') });
	/** As the mouse does it: the second press of a double-click has a 2. */
	const click = async (control: HTMLElement, detail: number) => {
		const isKept = await fireEvent.mouseDown(control, { detail });
		await fireEvent.click(control, { detail });
		return isKept;
	};

	it('leave only the top one to be used', () => {
		const below = renderDialog();
		const middle = over();
		const top = over();
		const quit = (rendered: ReturnType<typeof over>) =>
			within(rendered.container).getByRole('button', { name: 'Quit' });

		expect(dialogOf(below.save)).toHaveAttribute('inert');
		expect(dialogOf(quit(middle))).toHaveAttribute('inert');
		expect(dialogOf(quit(top))).not.toHaveAttribute('inert');
		top.unmount();
		expect(dialogOf(below.save)).toHaveAttribute('inert');
		expect(dialogOf(quit(middle))).not.toHaveAttribute('inert');
		middle.unmount();
		expect(dialogOf(below.save)).not.toHaveAttribute('inert');
	});

	it('give the one below the focus back after it can be used again', () => {
		const below = renderDialog();
		below.save.focus();
		const focus = vi.spyOn(below.save, 'focus').mockImplementation(() => {
			expect(dialogOf(below.save)).not.toHaveAttribute('inert');
		});
		const top = over();

		top.unmount();

		// Without scrolling: what is below stays as it was.
		expect(focus).toHaveBeenCalledExactlyOnceWith({ preventScroll: true });
	});

	it('keep the second click of a double-click on the top one from the one that comes free', async () => {
		const below = renderDialog();
		const save = vi.fn();
		below.save.addEventListener('click', save);
		await click(below.save, 1);
		save.mockClear();
		const top = over();
		await click(within(top.container).getByRole('button', { name: 'Quit' }), 1);
		top.unmount();

		expect(await click(below.save, 2)).toBe(false);
		expect(save).not.toHaveBeenCalled();

		await click(below.save, 1);
		expect(await click(below.save, 2)).toBe(true);
		expect(save).toHaveBeenCalledTimes(2);
	});

	it('keep the rest of a double-click from before them out', async () => {
		const dialog = renderDialog();
		const save = vi.fn();
		dialog.save.addEventListener('click', save);

		await click(dialog.save, 2);

		expect(save).not.toHaveBeenCalled();
	});

	it('keep a held Enter from pressing anything in them', async () => {
		const { save } = renderDialog();

		expect(await fireEvent.keyDown(save, { key: 'Enter' })).toBe(true);
		expect(await fireEvent.keyDown(save, { key: 'Enter', repeat: true })).toBe(false);
		expect(await fireEvent.keyDown(save, { key: 'a', repeat: true })).toBe(true);
	});

	it('leave a held Enter alone where it writes new lines', async () => {
		const { getByRole, getByTestId } = render(Modal, {
			title: 'Note',
			onClose: vi.fn(),
			children: body(
				'<textarea></textarea><div contenteditable="" data-testid="editor"></div>' +
					'<div contenteditable="false" data-testid="fixed"></div>'
			)
		});
		const isKept = (field: HTMLElement) => fireEvent.keyDown(field, { key: 'Enter', repeat: true });

		expect(await isKept(getByRole('textbox'))).toBe(true);
		expect(await isKept(getByTestId('editor'))).toBe(true);
		expect(await isKept(getByTestId('fixed'))).toBe(false);
	});

	/** As `<Modal><Modal /></Modal>` puts them: the second one is inside the first. */
	const writtenInside = (dialog: HTMLElement) => ({
		target: dialog,
		props: { title: 'Sure?', onClose: vi.fn(), children: body('<button>Yes</button>') }
	});

	it('leave one that is written inside another to be used, with its double-clicks', async () => {
		const below = renderDialog();
		const around = over();
		const aroundQuit = within(around.container).getByRole('button', { name: 'Quit' });
		const inner = render(Modal, writtenInside(dialogOf(aroundQuit) as HTMLElement));
		const yes = within(inner.container).getByRole('button', { name: 'Yes' });
		const press = vi.fn();
		yes.addEventListener('click', press);

		expect(yes.closest('[inert]')).toBeNull();
		expect(dialogOf(below.save)).toHaveAttribute('inert');
		await click(yes, 1);
		expect(await click(yes, 2)).toBe(true);
		expect(press).toHaveBeenCalledTimes(2);

		inner.unmount();
		expect(dialogOf(aroundQuit)).not.toHaveAttribute('inert');
		// The second click of a double-click that closed the inner one.
		expect(await click(aroundQuit, 2)).toBe(false);
	});

	it('leave one that opens together with the dialog around it to be used', async () => {
		const withOneInside = createRawSnippet(() => ({
			render: () => '<div></div>',
			setup: (element) => {
				const { target, props } = writtenInside(element as HTMLElement);
				const inner = mount(Modal, { target, props });
				return () => void unmount(inner);
			}
		}));

		const { getByRole } = render(Modal, {
			title: 'Settings',
			onClose: vi.fn(),
			children: withOneInside
		});

		const yes = getByRole('button', { name: 'Yes' });
		expect(yes.closest('[inert]')).toBeNull();
		await click(yes, 1);
		expect(await click(yes, 2)).toBe(true);
	});
});

describe('a Modal of a module window', () => {
	let moduleWindow: HTMLElement;
	let opener: HTMLButtonElement;
	let elsewhere: HTMLInputElement;
	let layer: HTMLElement;
	/** Whether the user works in the window. Two windows would each have their own. */
	let inFocus: boolean;
	let windowDialogs: WindowDialogs;

	/** As the app does it: what is in the window can't have the focus while it has a dialog. */
	const dialogsOf = (content: HTMLElement): WindowDialogs => ({
		open: (dialog) => {
			layer.append(dialog);
			for (const button of content.querySelectorAll('button')) button.disabled = true;
			return () => {
				dialog.remove();
				if (layer.childElementCount > 0) return;
				for (const button of content.querySelectorAll('button')) button.disabled = false;
			};
		},
		isOpen: () => layer.childElementCount > 0,
		isInFocus: () => inFocus
	});

	beforeEach(() => {
		moduleWindow = document.createElement('section');
		opener = document.createElement('button');
		moduleWindow.append(opener);
		elsewhere = document.createElement('input');
		layer = document.createElement('div');
		document.body.append(moduleWindow, elsewhere, layer);
		inFocus = true;
		windowDialogs = dialogsOf(moduleWindow);
		opener.focus();
	});

	afterEach(() => {
		moduleWindow.remove();
		elsewhere.remove();
		layer.remove();
	});

	const renderModal = (props: ComponentProps<typeof Modal>) =>
		render(
			Modal,
			{ props, context: new Map([[WINDOW_DIALOGS, windowDialogs]]) },
			{ baseElement: moduleWindow }
		);

	async function renderInWindow(title = 'Encoder') {
		const onClose = vi.fn();
		const rendered = renderModal({
			title,
			onClose,
			children: body('<input aria-label="Name" />'),
			actions: body('<button>Save</button>')
		});
		const dialog = within(await within(layer).findByRole('dialog', { name: title }));
		return { ...rendered, onClose, dialog };
	}

	it('goes to the dialog layer whole, and leaves nothing to see in the window', async () => {
		const { dialog } = await renderInWindow();

		expect(dialog.getByRole('textbox', { name: 'Name' })).toBeInTheDocument();
		expect(within(moduleWindow).queryByRole('dialog')).not.toBeInTheDocument();
		expect(moduleWindow).toHaveTextContent('');
	});

	it('gives the focus back to the window when it goes together with the dialog over it', async () => {
		const below = await renderInWindow('Below');
		const top = await renderInWindow('Top');
		expect(top.dialog.getByRole('textbox')).toHaveFocus();

		below.unmount();
		top.unmount();

		expect(opener).toHaveFocus();
	});

	it('leaves the user in another window when it closes, also with the focus still in it', async () => {
		const { unmount } = await renderInWindow();
		inFocus = false;

		unmount();

		expect(opener).not.toHaveFocus();
	});

	it('does not say it blocks the page, and puts no dark layer over it', async () => {
		await renderInWindow();

		expect(within(layer).getByRole('dialog')).not.toHaveAttribute('aria-modal');
		expect(document.querySelector('[data-modal]')).toBeNull();
	});

	it('is never larger than the workspace', async () => {
		await renderInWindow();

		expect(within(layer).getByRole('dialog')).toHaveClass('max-h-[100cqh]', 'max-w-[100cqw]');
	});

	it('is dragged by its header', async () => {
		const { dialog } = await renderInWindow();

		const handle = layer.querySelector('[data-drag-handle]');

		expect(handle).toContainElement(dialog.getByText('Encoder'));
		expect(handle).not.toContainElement(dialog.getByRole('textbox'));
	});

	it('is not dragged when it covers the page', () => {
		const { baseElement } = renderDialog();

		expect(baseElement.querySelector('[data-drag-handle]')).toBeNull();
	});

	it('puts the focus on the first control below the title', async () => {
		const { dialog } = await renderInWindow();

		expect(dialog.getByRole('textbox', { name: 'Name' })).toHaveFocus();
	});

	it('closes with Escape and goes round with Tab while the user works in its window', async () => {
		const { dialog, onClose } = await renderInWindow();
		dialog.getByRole('button', { name: 'Save' }).focus();

		expect(await pressTab()).toBe(true);
		expect(dialog.getByRole('button', { name: 'Close' })).toHaveFocus();
		await fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
		expect(onClose).toHaveBeenCalledOnce();
	});

	it('leaves Escape and Tab alone while the user works in another window', async () => {
		const { onClose } = await renderInWindow();
		inFocus = false;
		elsewhere.focus();

		expect(await pressTab()).toBe(false);
		await fireEvent.keyDown(elsewhere, { key: 'Escape' });

		expect(elsewhere).toHaveFocus();
		expect(onClose).not.toHaveBeenCalled();
	});

	it('gives the keys to the top dialog of its window only', async () => {
		const below = await renderInWindow();
		const top = await renderInWindow('No keychain');

		await fireEvent.keyDown(document.activeElement!, { key: 'Escape' });

		expect(top.onClose).toHaveBeenCalledOnce();
		expect(below.onClose).not.toHaveBeenCalled();
	});

	it('leaves the dialogs of another window out of it', async () => {
		const { onClose } = await renderInWindow();
		windowDialogs = { ...dialogsOf(moduleWindow), isInFocus: () => false };
		const other = await renderInWindow('Library');

		await fireEvent.keyDown(document.activeElement!, { key: 'Escape' });

		expect(onClose).toHaveBeenCalledOnce();
		expect(other.onClose).not.toHaveBeenCalled();
	});

	describe('under a dialog that covers the page', () => {
		it('gets no keys', async () => {
			const { onClose } = await renderInWindow();
			const quit = renderDialog();

			quit.save.focus();
			expect(await pressTab()).toBe(true);
			expect(quit.close).toHaveFocus();
			await fireEvent.keyDown(document.activeElement!, { key: 'Escape' });

			expect(onClose).not.toHaveBeenCalled();
		});

		it('gets the focus back when that closes', async () => {
			const { dialog } = await renderInWindow();
			const quit = renderDialog();

			quit.unmount();

			expect(dialog.getByRole('textbox', { name: 'Name' })).toHaveFocus();
		});

		it('leaves the focus there when it opens below it', async () => {
			const quit = renderDialog();
			quit.cancel.focus();

			await renderInWindow();

			expect(quit.cancel).toHaveFocus();
		});
	});

	describe('when it closes', () => {
		it('gives the focus back to what had it, which can take it again by then', async () => {
			const { unmount } = await renderInWindow();
			expect(opener).toBeDisabled();

			unmount();

			expect(within(layer).queryByRole('dialog')).not.toBeInTheDocument();
			expect(opener).toHaveFocus();
		});

		it('leaves the focus in another window', async () => {
			const { unmount } = await renderInWindow();
			inFocus = false;
			elsewhere.focus();

			unmount();

			expect(elsewhere).toHaveFocus();
		});

		it('takes no focus while the user works in another window, also when nothing there has it', async () => {
			const { unmount } = await renderInWindow();
			inFocus = false;
			(document.activeElement as HTMLElement).blur();

			unmount();

			expect(document.body).toHaveFocus();
		});

		it('gives the focus to the dialog of its window below it when what had it can not take it', async () => {
			const below = await renderInWindow();
			below.dialog.getByRole('button', { name: 'Save' }).focus();
			const top = await renderInWindow('No keychain');
			below.dialog.getByRole<HTMLButtonElement>('button', { name: 'Save' }).disabled = true;

			top.unmount();

			expect(within(layer).getByRole('dialog', { name: 'Encoder' })).toHaveFocus();
		});
	});
});
