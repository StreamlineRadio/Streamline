import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import MenuBar, { type Menu } from './MenuBar.svelte';

const onchoose = {
	open: vi.fn(),
	save: vi.fn(),
	small: vi.fn(),
	large: vi.fn(),
	grid: vi.fn(),
	about: vi.fn()
};

const menus = (
	overrides: Partial<Record<'file' | 'view' | 'help', Partial<Menu>>> = {}
): Menu[] => [
	{
		id: 'file',
		label: 'File',
		entries: [
			{ id: 'open', label: 'Open', onchoose: onchoose.open },
			{ id: 'save', label: 'Save', onchoose: onchoose.save },
			{ id: 'about', label: 'About', apart: true, onchoose: onchoose.about }
		],
		...overrides.file
	},
	{
		id: 'view',
		label: 'View',
		entries: [
			{ id: 'small', label: 'Small', kind: 'radio', checked: true, onchoose: onchoose.small },
			{ id: 'large', label: 'Large', kind: 'radio', checked: false, onchoose: onchoose.large },
			{
				id: 'grid',
				label: 'Grid',
				kind: 'check',
				checked: true,
				apart: true,
				onchoose: onchoose.grid
			}
		],
		...overrides.view
	},
	{
		id: 'help',
		label: 'Help',
		entries: [
			{ id: 'version', label: 'Version 1', kind: 'info' },
			{ id: 'docs', label: 'Docs', apart: true },
			{ id: 'logs', label: 'Logs' }
		],
		...overrides.help
	}
];

const title = (name: string) => screen.getByRole('menuitem', { name });
const item = (name: string) => screen.getByRole('menuitem', { name });
const open = async (name: string) => {
	await fireEvent.click(title(name));
	return screen.findByRole('menu', { name });
};
const key = (target: Element, name: string) => fireEvent.keyDown(target, { key: name });

describe('MenuBar', () => {
	beforeEach(() => {
		for (const handler of Object.values(onchoose)) handler.mockReset();
	});

	afterEach(() => {
		vi.restoreAllMocks();
	});

	describe('the bar', () => {
		it('shows the titles only, until one is opened', () => {
			render(MenuBar, { menus: menus() });

			expect(screen.getByRole('menubar', { name: 'Main menu' })).toBeInTheDocument();
			expect(screen.getAllByRole('menuitem').map((entry) => entry.textContent?.trim())).toEqual([
				'File',
				'View',
				'Help'
			]);
			for (const name of ['File', 'View', 'Help']) {
				expect(title(name)).toHaveAttribute('aria-haspopup', 'menu');
				expect(title(name)).toHaveAttribute('aria-expanded', 'false');
			}
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('is one tab stop: the first title, then the one the focus was on last', async () => {
			render(MenuBar, { menus: menus() });

			expect(screen.getAllByRole('menuitem').map((entry) => entry.tabIndex)).toEqual([0, -1, -1]);

			title('View').focus();

			await waitFor(() =>
				expect(screen.getAllByRole('menuitem').map((entry) => entry.tabIndex)).toEqual([-1, 0, -1])
			);
		});

		it('lies above the module windows, and its menus open over them', async () => {
			render(MenuBar, { menus: menus() });

			expect(screen.getByRole('menubar')).toHaveClass('relative', 'z-40');
			expect(await open('File')).toHaveClass('absolute', 'top-full', 'z-40');
		});

		it('skips a title that is disabled', async () => {
			render(MenuBar, { menus: menus({ file: { disabled: true } }) });

			expect(title('File')).toBeDisabled();
			expect(title('View').tabIndex).toBe(0);
			await fireEvent.click(title('File'));
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
			title('Help').focus();
			await key(title('Help'), 'ArrowRight');
			expect(title('View')).toHaveFocus();
			await key(title('View'), 'ArrowLeft');
			expect(title('Help')).toHaveFocus();
		});
	});

	describe('opening and closing with the mouse', () => {
		it('opens a menu on a click, with the focus on its first entry', async () => {
			render(MenuBar, { menus: menus() });

			const menu = await open('File');

			expect(title('File')).toHaveAttribute('aria-expanded', 'true');
			expect(title('File')).toHaveAttribute('aria-controls', menu.id);
			await waitFor(() => expect(item('Open')).toHaveFocus());
		});

		it('closes the menu on a second click on its title', async () => {
			render(MenuBar, { menus: menus() });
			await open('File');

			await fireEvent.click(title('File'));

			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
			expect(title('File')).toHaveAttribute('aria-expanded', 'false');
		});

		it('closes on a press anywhere outside the bar, and stays open on one inside the menu', async () => {
			render(MenuBar, { menus: menus() });
			await open('Help');

			await fireEvent.mouseDown(item('Version 1'));
			expect(screen.getByRole('menu')).toBeInTheDocument();

			await fireEvent.mouseDown(document.body);
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('opens another menu when the pointer moves onto its title while one is open', async () => {
			render(MenuBar, { menus: menus() });
			await open('File');

			await fireEvent.pointerEnter(title('View'));

			expect(await screen.findByRole('menu', { name: 'View' })).toBeInTheDocument();
			expect(screen.getAllByRole('menu')).toHaveLength(1);
			expect(title('View')).toHaveFocus();
		});

		it('opens nothing when the pointer moves onto a title while no menu is open', async () => {
			render(MenuBar, { menus: menus() });

			await fireEvent.pointerEnter(title('View'));

			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('keeps the menu it has when the pointer moves onto a disabled title', async () => {
			render(MenuBar, { menus: menus({ view: { disabled: true } }) });
			await open('File');

			await fireEvent.pointerEnter(title('View'));

			expect(screen.getByRole('menu', { name: 'File' })).toBeInTheDocument();
		});
	});

	describe('choosing', () => {
		it('runs the entry that is clicked, closes the menu and gives the focus to its title', async () => {
			render(MenuBar, { menus: menus() });
			await open('File');

			await fireEvent.click(item('Save'));

			expect(onchoose.save).toHaveBeenCalledOnce();
			expect(onchoose.open).not.toHaveBeenCalled();
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
			expect(title('File')).toHaveFocus();
		});

		it('runs the entry with Enter, once', async () => {
			render(MenuBar, { menus: menus() });
			await open('File');
			await waitFor(() => expect(item('Open')).toHaveFocus());

			await key(item('Open'), 'Enter');

			expect(onchoose.open).toHaveBeenCalledOnce();
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('does not take Enter from the browser on an entry it leaves alone', async () => {
			render(MenuBar, { menus: menus() });
			await open('Help');

			const notCancelled = await key(item('Version 1'), 'Enter');

			expect(notCancelled).toBe(true);
			expect(screen.getByRole('menu')).toBeInTheDocument();
		});

		it('closes after a radio or a check entry, like a desktop menu', async () => {
			render(MenuBar, { menus: menus() });
			await open('View');

			await fireEvent.click(screen.getByRole('menuitemradio', { name: 'Large' }));
			expect(onchoose.large).toHaveBeenCalledOnce();
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();

			await open('View');
			await fireEvent.click(screen.getByRole('menuitemcheckbox', { name: 'Grid' }));
			expect(onchoose.grid).toHaveBeenCalledOnce();
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('shows what is on with aria-checked, and follows the entries it is given', async () => {
			const { rerender } = render(MenuBar, { menus: menus() });
			await open('View');

			expect(screen.getByRole('menuitemradio', { name: 'Small' })).toBeChecked();
			expect(screen.getByRole('menuitemradio', { name: 'Large' })).not.toBeChecked();
			expect(screen.getByRole('menuitemcheckbox', { name: 'Grid' })).toBeChecked();

			await rerender({
				menus: menus({
					view: {
						entries: [
							{ id: 'small', label: 'Small', kind: 'radio', checked: false },
							{ id: 'large', label: 'Large', kind: 'radio', checked: true },
							{ id: 'grid', label: 'Grid', kind: 'check', checked: false }
						]
					}
				})
			});

			expect(screen.getByRole('menuitemradio', { name: 'Large' })).toBeChecked();
			expect(screen.getByRole('menuitemradio', { name: 'Small' })).not.toBeChecked();
			expect(screen.getByRole('menuitemcheckbox', { name: 'Grid' })).not.toBeChecked();
		});

		it('keeps the label in the same place whether the entry is on or off', async () => {
			render(MenuBar, { menus: menus() });
			await open('View');

			const labelOf = (name: string) =>
				screen.getByRole(name === 'Grid' ? 'menuitemcheckbox' : 'menuitemradio', { name });
			const slots = ['Small', 'Large', 'Grid'].map(
				(name) => labelOf(name).firstElementChild?.className
			);

			expect(new Set(slots).size).toBe(1);
		});

		it('leaves a line of plain information alone: no click, no focus, no key', async () => {
			render(MenuBar, { menus: menus() });
			await open('Help');

			await fireEvent.click(item('Version 1'));

			expect(item('Version 1')).toHaveAttribute('aria-disabled', 'true');
			expect(item('Version 1').tabIndex).not.toBe(0);
			expect(screen.getByRole('menu')).toBeInTheDocument();
		});
	});

	describe('keys on a title', () => {
		it('goes to the next title with Right and the one before with Left, around the ends', async () => {
			render(MenuBar, { menus: menus() });
			title('File').focus();

			await key(title('File'), 'ArrowRight');
			expect(title('View')).toHaveFocus();
			await key(title('View'), 'ArrowRight');
			expect(title('Help')).toHaveFocus();
			await key(title('Help'), 'ArrowRight');
			expect(title('File')).toHaveFocus();
			await key(title('File'), 'ArrowLeft');
			expect(title('Help')).toHaveFocus();
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('goes to the first and the last title with Home and End', async () => {
			render(MenuBar, { menus: menus() });
			title('View').focus();

			await key(title('View'), 'End');
			expect(title('Help')).toHaveFocus();
			await key(title('Help'), 'Home');
			expect(title('File')).toHaveFocus();
		});

		it('opens the menu with Down or Enter on the first entry, and with Up on the last', async () => {
			render(MenuBar, { menus: menus() });
			title('File').focus();

			await key(title('File'), 'ArrowDown');
			await waitFor(() => expect(item('Open')).toHaveFocus());
			await key(item('Open'), 'Escape');
			await key(title('File'), 'Enter');
			await waitFor(() => expect(item('Open')).toHaveFocus());
			await key(item('Open'), 'Escape');
			await key(title('File'), 'ArrowUp');
			await waitFor(() => expect(item('About')).toHaveFocus());
		});

		it('does not press the title a second time when Enter opens it', async () => {
			render(MenuBar, { menus: menus() });
			title('File').focus();

			const notCancelled = await key(title('File'), 'Enter');

			expect(notCancelled).toBe(false);
			expect(screen.getByRole('menu')).toBeInTheDocument();
		});

		it('leaves the other keys to the browser', async () => {
			render(MenuBar, { menus: menus() });
			title('File').focus();

			expect(await key(title('File'), 'a')).toBe(true);
			expect(await key(title('File'), 'Escape')).toBe(true);
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});
	});

	describe('keys in an open menu', () => {
		it('moves between the entries with Up and Down, around the ends, and with Home and End', async () => {
			render(MenuBar, { menus: menus() });
			const menu = await open('File');
			await waitFor(() => expect(item('Open')).toHaveFocus());

			await key(menu, 'ArrowDown');
			expect(item('Save')).toHaveFocus();
			await key(menu, 'End');
			expect(item('About')).toHaveFocus();
			await key(menu, 'ArrowDown');
			expect(item('Open')).toHaveFocus();
			await key(menu, 'ArrowUp');
			expect(item('About')).toHaveFocus();
			await key(menu, 'Home');
			expect(item('Open')).toHaveFocus();
		});

		it('skips a line of plain information', async () => {
			render(MenuBar, { menus: menus() });
			const menu = await open('Help');
			await waitFor(() => expect(item('Docs')).toHaveFocus());

			await key(menu, 'ArrowUp');

			expect(item('Logs')).toHaveFocus();
			await key(menu, 'Home');
			expect(item('Docs')).toHaveFocus();
		});

		it('goes to the next menu with Right and to the one before with Left, with that menu open', async () => {
			render(MenuBar, { menus: menus() });
			const menu = await open('File');
			await waitFor(() => expect(item('Open')).toHaveFocus());

			await key(menu, 'ArrowRight');

			expect(await screen.findByRole('menu', { name: 'View' })).toBeInTheDocument();
			expect(screen.getAllByRole('menu')).toHaveLength(1);
			await waitFor(() =>
				expect(screen.getByRole('menuitemradio', { name: 'Small' })).toHaveFocus()
			);
			await key(screen.getByRole('menu'), 'ArrowLeft');
			expect(await screen.findByRole('menu', { name: 'File' })).toBeInTheDocument();
			await waitFor(() => expect(item('Open')).toHaveFocus());
			await key(screen.getByRole('menu'), 'ArrowLeft');
			expect(await screen.findByRole('menu', { name: 'Help' })).toBeInTheDocument();
			await waitFor(() => expect(item('Docs')).toHaveFocus());
		});

		it('goes to the next menu with Right also from the title of a menu the pointer opened', async () => {
			render(MenuBar, { menus: menus() });
			await open('File');
			await fireEvent.pointerEnter(title('View'));
			await waitFor(() => expect(title('View')).toHaveFocus());

			await key(title('View'), 'ArrowRight');

			expect(await screen.findByRole('menu', { name: 'Help' })).toBeInTheDocument();
		});

		it('closes on Escape and gives the focus to the title', async () => {
			render(MenuBar, { menus: menus() });
			await open('File');

			await key(item('Open'), 'Escape');

			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
			expect(title('File')).toHaveFocus();
		});

		it('closes on Escape when the focus is not in the bar', async () => {
			render(MenuBar, { menus: menus() });
			await open('File');

			await key(document.body, 'Escape');

			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('closes on Tab, with the focus on the title, so that the browser goes on from there', async () => {
			render(MenuBar, { menus: menus() });
			await open('File');

			const notCancelled = await key(item('Open'), 'Tab');

			expect(notCancelled).toBe(true);
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
			expect(title('File')).toHaveFocus();
		});
	});

	describe('a menu in a small window', () => {
		it('can be scrolled when it is taller than the window, and is no wider than the window', async () => {
			render(MenuBar, { menus: menus() });

			const menu = await open('File');

			expect(menu).toHaveClass('overflow-y-auto');
			expect(menu.className).toMatch(/max-h-\[calc\(100vh-/);
			expect(menu.className).toMatch(/max-w-\[calc\(100vw-/);
		});

		it('moves left until it is inside the window when it reaches past the right edge', async () => {
			vi.spyOn(window, 'innerWidth', 'get').mockReturnValue(300);
			vi.spyOn(Element.prototype, 'getBoundingClientRect').mockReturnValue({
				left: 200,
				right: 350,
				top: 0,
				bottom: 100,
				width: 150,
				height: 100,
				x: 200,
				y: 0,
				toJSON: () => ({})
			});
			render(MenuBar, { menus: menus() });

			const menu = await open('File');

			expect(menu.style.translate).toBe('-58px');
		});

		it('stays where it is when it fits', async () => {
			vi.spyOn(window, 'innerWidth', 'get').mockReturnValue(1000);
			render(MenuBar, { menus: menus() });

			const menu = await open('File');

			expect(menu.style.translate).toBe('');
		});
	});
});
