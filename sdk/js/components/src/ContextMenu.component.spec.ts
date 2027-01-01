import { faPlus } from '@fortawesome/free-solid-svg-icons';
import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import ContextMenu, { type MenuItem } from './ContextMenu.svelte';

function renderMenu(items: MenuItem[], position = { x: 40, y: 60 }) {
	const onClose = vi.fn();
	const rendered = render(ContextMenu, { items, label: 'Song menu', onClose, ...position });
	return { ...rendered, onClose };
}

const menu = () => screen.getByRole('menu', { name: 'Song menu' });
const entry = (name: string) => screen.getByRole('menuitem', { name });

describe('ContextMenu', () => {
	let opener: HTMLButtonElement;

	beforeEach(() => {
		opener = document.createElement('button');
		document.body.append(opener);
		opener.focus();
	});

	afterEach(() => {
		opener.remove();
		vi.restoreAllMocks();
	});

	it('lists the items under the name it is given, at the point it opens at', () => {
		renderMenu([{ label: 'Remove' }, { label: 'Select all' }]);

		expect(
			within(menu())
				.getAllByRole('menuitem')
				.map((item) => item.textContent?.trim())
		).toEqual(['Remove', 'Select all']);
		expect(menu()).toHaveStyle({ left: '40px', top: '60px' });
	});

	it('takes no room of its own in the list it opens in, so nothing around it moves', () => {
		const { container } = renderMenu([{ label: 'One' }]);

		expect(container.firstElementChild).toHaveClass('contents');
		expect(menu()).toHaveClass('fixed');
	});

	it('puts the focus on the first item that can be used', () => {
		renderMenu([{ label: 'Remove', disabled: true }, { label: 'Select all' }]);

		expect(entry('Select all')).toHaveFocus();
	});

	it('runs the item that is clicked and closes', async () => {
		const onselect = vi.fn();
		const { onClose } = renderMenu([{ label: 'Remove', onselect }]);

		await fireEvent.click(entry('Remove'));

		expect(onselect).toHaveBeenCalledOnce();
		expect(onClose).toHaveBeenCalledOnce();
	});

	it('leaves an item that is off alone', async () => {
		const onselect = vi.fn();
		const { onClose } = renderMenu([{ label: 'Remove', onselect, disabled: true }]);

		await fireEvent.click(entry('Remove'));

		expect(onselect).not.toHaveBeenCalled();
		expect(onClose).not.toHaveBeenCalled();
		expect(entry('Remove')).toBeDisabled();
	});

	it('shows the icon of an item before its label, which screen readers skip', () => {
		renderMenu([{ label: 'Deck', icon: faPlus }, { label: 'Library' }]);

		const icon = entry('Deck').querySelector('svg');
		expect(icon).toHaveAttribute('data-icon', 'plus');
		expect(icon).toHaveAttribute('aria-hidden', 'true');
		expect(entry('Deck').textContent?.trim()).toBe('Deck');
		expect(entry('Library').querySelector('svg')).toBeNull();
	});

	it('says of an item that turns something on and off whether it is on, and checks it then', () => {
		renderMenu([
			{ label: 'Grid', checked: true },
			{ label: 'Snap', checked: false },
			{ label: 'Remove' }
		]);

		const [grid, snap] = within(menu()).getAllByRole('menuitemcheckbox');
		expect(grid).toBeChecked();
		expect(snap).not.toBeChecked();
		expect(grid.querySelector('svg')!.parentElement).not.toHaveClass('invisible');
		// It keeps the room of the check, so the menu is as wide either way.
		expect(snap.querySelector('svg')!.parentElement).toHaveClass('invisible');
		expect(entry('Remove').querySelector('svg')).toBeNull();
	});

	it('draws a line above an item that asks for one', () => {
		renderMenu([{ label: 'Remove' }, { label: 'Select all', separator: true }]);

		expect(within(menu()).getAllByRole('separator')).toHaveLength(1);
	});

	it('moves through the items with the arrow keys, round the ends, skipping what is off', async () => {
		renderMenu([{ label: 'One' }, { label: 'Two', disabled: true }, { label: 'Three' }]);

		await fireEvent.keyDown(entry('One'), { key: 'ArrowDown' });
		expect(entry('Three')).toHaveFocus();
		await fireEvent.keyDown(entry('Three'), { key: 'ArrowDown' });
		expect(entry('One')).toHaveFocus();
		await fireEvent.keyDown(entry('One'), { key: 'ArrowUp' });
		expect(entry('Three')).toHaveFocus();
		await fireEvent.keyDown(entry('Three'), { key: 'Home' });
		expect(entry('One')).toHaveFocus();
		await fireEvent.keyDown(entry('One'), { key: 'End' });
		expect(entry('Three')).toHaveFocus();
	});

	it('runs the focused item with Enter and with Space', async () => {
		const first = vi.fn();
		const second = vi.fn();
		const { onClose } = renderMenu([
			{ label: 'One', onselect: first },
			{ label: 'Two', onselect: second }
		]);

		await fireEvent.keyDown(entry('One'), { key: 'Enter' });
		expect(first).toHaveBeenCalledOnce();
		await fireEvent.keyDown(entry('Two'), { key: ' ' });
		expect(second).toHaveBeenCalledOnce();
		expect(onClose).toHaveBeenCalledTimes(2);
	});

	it('leaves a key alone that the app already handled, and runs the item when it did not', async () => {
		const onselect = vi.fn();
		const { onClose } = renderMenu([{ label: 'One', onselect }]);
		const handleSpace = (event: KeyboardEvent) => event.preventDefault();

		window.addEventListener('keydown', handleSpace, { capture: true });
		try {
			await fireEvent.keyDown(entry('One'), { key: ' ' });
		} finally {
			window.removeEventListener('keydown', handleSpace, { capture: true });
		}
		expect(onselect).not.toHaveBeenCalled();
		expect(onClose).not.toHaveBeenCalled();

		await fireEvent.keyDown(entry('One'), { key: ' ' });
		expect(onselect).toHaveBeenCalledOnce();
		expect(onClose).toHaveBeenCalledOnce();
	});

	it('closes on Escape and hands the focus back to what had it', async () => {
		const { onClose, unmount } = renderMenu([{ label: 'One' }]);
		expect(opener).not.toHaveFocus();

		await fireEvent.keyDown(entry('One'), { key: 'Escape' });
		expect(onClose).toHaveBeenCalledOnce();
		unmount();

		expect(opener).toHaveFocus();
	});

	it('closes when the user presses outside it, and not when they press inside', async () => {
		const { onClose } = renderMenu([{ label: 'One' }]);

		await fireEvent.pointerDown(entry('One'));
		expect(onClose).not.toHaveBeenCalled();
		await fireEvent.pointerDown(document.body);

		expect(onClose).toHaveBeenCalledOnce();
	});

	it('leaves the focus to what the user presses outside it, instead of handing it back', async () => {
		const { unmount } = renderMenu([{ label: 'One' }]);

		await fireEvent.pointerDown(document.body);
		unmount();

		expect(opener).not.toHaveFocus();
	});

	it('closes when the window loses focus or is resized', async () => {
		const { onClose } = renderMenu([{ label: 'One' }]);

		await fireEvent.blur(window);
		await fireEvent.resize(window);

		expect(onClose).toHaveBeenCalledTimes(2);
	});

	it('closes when the focus goes elsewhere, as when a dialog opens, and leaves it there', async () => {
		const { onClose, unmount } = renderMenu([{ label: 'One' }, { label: 'Two' }]);
		entry('Two').focus();
		expect(onClose).not.toHaveBeenCalled();
		const elsewhere = document.createElement('button');
		document.body.append(elsewhere);

		elsewhere.focus();
		expect(onClose).toHaveBeenCalledOnce();
		unmount();

		expect(elsewhere).toHaveFocus();
		elsewhere.remove();
	});

	describe('in front of the page', () => {
		let shown: { element: HTMLElement; wasPlaced: boolean }[];
		// jsdom hides what has the attribute, as it can't show it in a top layer.
		const menuNamed = (name: string) =>
			document.querySelector<HTMLElement>(`[role="menu"][aria-label="${name}"]`)!;

		beforeEach(() => {
			shown = [];
			const measured = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect');
			HTMLElement.prototype.showPopover = function () {
				shown.push({ element: this, wasPlaced: measured.mock.contexts.includes(this) });
			};
		});

		afterEach(() => {
			Reflect.deleteProperty(HTMLElement.prototype, 'showPopover');
		});

		it('is shown in the top layer, over dialogs, before its place is worked out', () => {
			renderMenu([{ label: 'One' }]);

			expect(menuNamed('Song menu')).toHaveAttribute('popover', 'manual');
			expect(shown).toEqual([{ element: menuNamed('Song menu'), wasPlaced: false }]);
		});

		it('is where it was asked to open there too, and not in the middle of the page', () => {
			renderMenu([{ label: 'One' }]);

			expect(menuNamed('Song menu')).toHaveClass('m-0', 'inset-auto');
			expect(menuNamed('Song menu')).toHaveStyle({ left: '40px', top: '60px' });
		});

		it('has its submenus there too, over itself', async () => {
			renderMenu([{ label: 'Sort all', items: [{ label: 'Title' }] }]);

			await fireEvent.click(screen.getByText('Sort all'));

			expect(shown.map(({ element }) => element)).toEqual([
				menuNamed('Song menu'),
				menuNamed('Sort all')
			]);
		});
	});

	it('closes on Tab, which leaves the menu', async () => {
		const { onClose } = renderMenu([{ label: 'One' }]);

		await fireEvent.keyDown(entry('One'), { key: 'Tab' });

		expect(onClose).toHaveBeenCalledOnce();
	});

	it('closes on Shift+Tab, also where the browser does not name the key', async () => {
		const { onClose } = renderMenu([{ label: 'One' }]);

		await fireEvent.keyDown(entry('One'), { key: 'Unidentified', code: 'Tab', shiftKey: true });

		expect(onClose).toHaveBeenCalledOnce();
	});

	it('keeps inside the window when it opens near the right or bottom edge', () => {
		vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue({
			width: 200,
			height: 100,
			top: 0,
			left: 0,
			right: 200,
			bottom: 100,
			x: 0,
			y: 0,
			toJSON: () => ({})
		});
		vi.stubGlobal('innerWidth', 300);
		vi.stubGlobal('innerHeight', 200);

		renderMenu([{ label: 'One' }], { x: 250, y: 190 });

		expect(menu()).toHaveStyle({ left: '96px', top: '96px' });
		vi.unstubAllGlobals();
	});

	describe('with a submenu', () => {
		const withSubmenu = (onselect = vi.fn()): MenuItem[] => [
			{ label: 'Sort all', items: [{ label: 'Title', items: [{ label: 'Ascending', onselect }] }] },
			{ label: 'Select all' }
		];

		it('opens it with the right arrow, and puts the focus in it', async () => {
			renderMenu(withSubmenu());
			expect(entry('Sort all')).toHaveAttribute('aria-haspopup', 'menu');
			expect(entry('Sort all')).toHaveAttribute('aria-expanded', 'false');

			await fireEvent.keyDown(entry('Sort all'), { key: 'ArrowRight' });

			expect(entry('Sort all')).toHaveAttribute('aria-expanded', 'true');
			expect(entry('Title')).toHaveFocus();
		});

		it('opens it with Enter and with a click, and does not close the menu for that', async () => {
			const { onClose } = renderMenu(withSubmenu());

			await fireEvent.keyDown(entry('Sort all'), { key: 'Enter' });
			expect(entry('Title')).toBeInTheDocument();
			await fireEvent.keyDown(entry('Title'), { key: 'ArrowLeft' });
			await fireEvent.click(entry('Sort all'));

			expect(entry('Title')).toHaveFocus();
			expect(onClose).not.toHaveBeenCalled();
		});

		it('opens it when the pointer moves onto the item, and closes it when it moves to another', async () => {
			renderMenu(withSubmenu());

			await fireEvent.pointerEnter(entry('Sort all'));
			expect(entry('Title')).toBeInTheDocument();
			expect(entry('Title')).not.toHaveFocus();
			await fireEvent.pointerEnter(entry('Select all'));

			expect(screen.queryByRole('menuitem', { name: 'Title' })).not.toBeInTheDocument();
		});

		it('takes the focus back when the pointer closes a submenu that has it, so Escape still closes the menu', async () => {
			const { onClose } = renderMenu(withSubmenu());
			await fireEvent.keyDown(entry('Sort all'), { key: 'ArrowRight' });
			await fireEvent.keyDown(entry('Title'), { key: 'ArrowRight' });
			expect(entry('Ascending')).toHaveFocus();

			await fireEvent.pointerEnter(entry('Select all'));

			expect(screen.queryByRole('menuitem', { name: 'Title' })).not.toBeInTheDocument();
			expect(entry('Sort all')).toHaveFocus();
			await fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
			expect(onClose).toHaveBeenCalledOnce();
		});

		it('leaves the focus where it is when the pointer closes a submenu without it, or stays on its item', async () => {
			renderMenu(withSubmenu());
			entry('Select all').focus();
			await fireEvent.pointerEnter(entry('Sort all'));
			await fireEvent.pointerEnter(entry('Select all'));
			expect(entry('Select all')).toHaveFocus();

			await fireEvent.keyDown(entry('Sort all'), { key: 'ArrowRight' });
			await fireEvent.pointerEnter(entry('Sort all'));
			expect(entry('Title')).toHaveFocus();
		});

		it('opens each submenu beside its own item when the pointer goes from one to the next', async () => {
			const tops: Record<string, number> = { Title: 100, Artist: 130 };
			vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (
				this: HTMLElement
			) {
				return new DOMRect(0, tops[this.textContent!.trim()] ?? 0, 100, 30);
			});
			renderMenu([
				{ label: 'Title', items: [{ label: 'Ascending' }] },
				{ label: 'Artist', items: [{ label: 'Ascending' }] }
			]);

			await fireEvent.pointerEnter(entry('Title'));
			expect(screen.getByRole('menu', { name: 'Title' })).toHaveStyle({ top: '100px' });
			await fireEvent.pointerEnter(entry('Artist'));

			expect(screen.getByRole('menu', { name: 'Artist' })).toHaveStyle({ top: '130px' });
		});

		it('closes only the submenu on the left arrow and on Escape, and hands the focus back', async () => {
			const { onClose } = renderMenu(withSubmenu());
			await fireEvent.keyDown(entry('Sort all'), { key: 'ArrowRight' });

			await fireEvent.keyDown(entry('Title'), { key: 'ArrowLeft' });
			expect(screen.queryByRole('menuitem', { name: 'Title' })).not.toBeInTheDocument();
			expect(entry('Sort all')).toHaveFocus();
			await fireEvent.keyDown(entry('Sort all'), { key: 'ArrowRight' });
			await fireEvent.keyDown(entry('Title'), { key: 'Escape' });

			expect(screen.queryByRole('menuitem', { name: 'Title' })).not.toBeInTheDocument();
			expect(entry('Sort all')).toHaveFocus();
			expect(onClose).not.toHaveBeenCalled();
		});

		it('runs an item of a submenu two levels down and closes everything', async () => {
			const onselect = vi.fn();
			const { onClose } = renderMenu(withSubmenu(onselect));
			await fireEvent.keyDown(entry('Sort all'), { key: 'ArrowRight' });
			await fireEvent.keyDown(entry('Title'), { key: 'ArrowRight' });

			await fireEvent.click(entry('Ascending'));

			expect(onselect).toHaveBeenCalledOnce();
			expect(onClose).toHaveBeenCalledOnce();
		});

		it('does not open the submenu of an item that is off', async () => {
			renderMenu([{ label: 'Sort all', disabled: true, items: [{ label: 'Title' }] }]);

			await fireEvent.click(entry('Sort all'));
			await fireEvent.pointerEnter(entry('Sort all'));

			expect(screen.queryByRole('menuitem', { name: 'Title' })).not.toBeInTheDocument();
		});

		it('does not close when the user presses inside the submenu', async () => {
			const { onClose } = renderMenu(withSubmenu());
			await fireEvent.keyDown(entry('Sort all'), { key: 'ArrowRight' });

			await fireEvent.pointerDown(entry('Title'));

			expect(onClose).not.toHaveBeenCalled();
		});
	});
});
