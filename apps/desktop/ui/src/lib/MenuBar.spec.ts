import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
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

		it('lies under the backdrop of a dialog, and its menus open over the module windows', async () => {
			render(MenuBar, { menus: menus() });

			expect(screen.getByRole('menubar')).toHaveClass('relative');
			expect(screen.getByRole('menubar')).not.toHaveClass('z-40');
			expect(await open('File')).toHaveClass('absolute', 'top-full', 'z-40');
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

		it('closes on Shift+Tab the same, also where the browser does not name the key', async () => {
			render(MenuBar, { menus: menus() });
			await open('File');

			const notCancelled = await fireEvent.keyDown(item('Open'), {
				key: 'Unidentified',
				code: 'Tab',
				shiftKey: true
			});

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

	describe('the window losing the focus', () => {
		const loseTheFocus = () => fireEvent.blur(window);

		it('closes an open menu, and leaves the focus on its title, not on a hidden entry', async () => {
			render(MenuBar, { menus: menus() });
			await open('File');
			await waitFor(() => expect(item('Open')).toHaveFocus());

			await loseTheFocus();

			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
			expect(title('File')).toHaveFocus();
			expect(title('File')).toHaveAttribute('aria-expanded', 'false');
		});

		it('does nothing while no menu is open', async () => {
			render(MenuBar, { menus: menus() });
			title('View').focus();

			await loseTheFocus();

			expect(title('View')).toHaveFocus();
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('keeps the menu open while the focus only moves inside the window', async () => {
			const outside = document.body.appendChild(document.createElement('button'));
			render(MenuBar, { menus: menus() });
			await open('File');
			await waitFor(() => expect(item('Open')).toHaveFocus());

			outside.focus();
			await fireEvent.blur(item('Save'));
			await fireEvent.focusOut(item('Save'));

			expect(screen.getByRole('menu', { name: 'File' })).toBeInTheDocument();
			outside.remove();
		});
	});

	describe('a dialog', () => {
		afterEach(() =>
			document.querySelectorAll('[data-modal]').forEach((element) => element.remove())
		);

		const dialog = () => {
			const element = document.createElement('div');
			element.setAttribute('data-modal', '');
			document.body.append(element);
			return element;
		};

		it('leaves the bar inert while it is open, and closes the menu that was open', async () => {
			render(MenuBar, { menus: menus() });
			await open('File');

			const element = dialog();

			await waitFor(() => expect(screen.queryByRole('menu')).not.toBeInTheDocument());
			expect(screen.getByRole('menubar').inert).toBe(true);
			element.remove();
			await waitFor(() => expect(screen.getByRole('menubar').inert).toBe(false));
			await open('File');
		});

		/** Opens with the focus in it, and leaves the focus nowhere when it goes, as the bar is inert. */
		const dialogWithFocus = () => {
			const element = dialog();
			element.tabIndex = -1;
			element.focus();
			return element;
		};

		it('that a menu opened gives the focus back to the title of that menu', async () => {
			let element: HTMLElement | undefined;
			const withDialog = menus();
			withDialog[0].entries[0].onchoose = () => (element = dialogWithFocus());
			render(MenuBar, { menus: withDialog });
			await open('File');
			await fireEvent.click(item('Open'));
			await waitFor(() => expect(screen.getByRole('menubar').inert).toBe(true));

			element?.remove();

			await waitFor(() => expect(title('File')).toHaveFocus());
			expect(screen.getByRole('menubar').inert).toBe(false);
		});

		it('leaves the focus alone when it did not come from a menu, or when the user moved it', async () => {
			render(MenuBar, { menus: menus() });
			const fromElsewhere = dialogWithFocus();
			await waitFor(() => expect(screen.getByRole('menubar').inert).toBe(true));
			fromElsewhere.remove();
			await waitFor(() => expect(screen.getByRole('menubar').inert).toBe(false));
			expect(document.body).toHaveFocus();

			title('File').focus();
			const fromTheMenu = dialogWithFocus();
			await waitFor(() => expect(screen.getByRole('menubar').inert).toBe(true));
			const field = document.createElement('input');
			document.body.append(field);
			field.focus();
			fromTheMenu.remove();
			await waitFor(() => expect(screen.getByRole('menubar').inert).toBe(false));
			expect(field).toHaveFocus();
			field.remove();
		});

		it('is inert from the start when a dialog is already open', () => {
			const element = dialog();

			render(MenuBar, { menus: menus() });

			expect(screen.getByRole('menubar').inert).toBe(true);
			element.remove();
		});

		it('leaves Escape to the dialog: the bar closes nothing', async () => {
			render(MenuBar, { menus: menus() });
			const element = dialog();
			await waitFor(() => expect(screen.getByRole('menubar').inert).toBe(true));

			const handled = vi.fn();
			window.addEventListener('keydown', handled);
			await key(document.body, 'Escape');
			window.removeEventListener('keydown', handled);

			expect(handled).toHaveBeenCalledOnce();
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
			element.remove();
		});
	});

	describe('a key held down', () => {
		it('chooses an entry once, not again for every repeat of Enter', async () => {
			render(MenuBar, { menus: menus() });
			await open('File');
			await waitFor(() => expect(item('Open')).toHaveFocus());

			const notCancelled = await fireEvent.keyDown(item('Open'), { key: 'Enter', repeat: true });

			expect(notCancelled).toBe(false);
			expect(onchoose.open).not.toHaveBeenCalled();
			expect(screen.getByRole('menu')).toBeInTheDocument();
		});

		it('opens a menu on a title once, not again for every repeat of Enter', async () => {
			render(MenuBar, { menus: menus() });
			title('File').focus();

			await fireEvent.keyDown(title('File'), { key: 'Enter', repeat: true });

			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});
	});

	describe('a press on the empty part of the bar', () => {
		it('closes the menu, and the focus goes to the title, not to the bar', async () => {
			render(MenuBar, { menus: menus() });
			await open('File');

			const notCancelled = await fireEvent.mouseDown(screen.getByRole('menubar'));

			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
			expect(notCancelled).toBe(false);
			expect(title('File')).toHaveFocus();
		});
	});

	describe('the pointer of a touch screen', () => {
		it('does not open a menu when it reaches a title: the tap that follows opens it once', async () => {
			render(MenuBar, { menus: menus() });
			await open('File');

			await fireEvent.pointerEnter(title('View'), { pointerType: 'touch' });
			expect(screen.getByRole('menu', { name: 'File' })).toBeInTheDocument();
			await fireEvent.click(title('View'));

			expect(await screen.findByRole('menu', { name: 'View' })).toBeInTheDocument();
		});

		it('still opens a menu when a mouse reaches a title', async () => {
			render(MenuBar, { menus: menus() });
			await open('File');

			await fireEvent.pointerEnter(title('View'), { pointerType: 'mouse' });

			expect(await screen.findByRole('menu', { name: 'View' })).toBeInTheDocument();
		});
	});

	describe('Up and Down after a click on a line of plain information', () => {
		it('go to the last and the first entry, as the focus is on the menu itself', async () => {
			render(MenuBar, { menus: menus() });
			const menu = await open('Help');
			await fireEvent.click(item('Version 1'));
			menu.focus();

			await key(menu, 'ArrowUp');
			expect(item('Logs')).toHaveFocus();

			menu.focus();
			await key(menu, 'ArrowDown');
			expect(item('Docs')).toHaveFocus();
		});
	});

	describe('a window that is resized while a menu is open', () => {
		const wide = {
			left: 200,
			right: 350,
			top: 0,
			bottom: 100,
			width: 150,
			height: 100,
			x: 200,
			y: 0
		};

		it('places the menu again', async () => {
			const innerWidth = vi.spyOn(window, 'innerWidth', 'get').mockReturnValue(1000);
			vi.spyOn(Element.prototype, 'getBoundingClientRect').mockReturnValue({
				...wide,
				toJSON: () => ({})
			});
			render(MenuBar, { menus: menus() });
			const menu = await open('File');
			expect(menu.style.translate).toBe('');

			innerWidth.mockReturnValue(300);
			await fireEvent(window, new Event('resize'));

			await waitFor(() => expect(menu.style.translate).toBe('-58px'));
			innerWidth.mockReturnValue(1000);
			await fireEvent(window, new Event('resize'));
			await waitFor(() => expect(menu.style.translate).toBe(''));
		});
	});

	describe('a submenu', () => {
		const settings = (): Menu[] => [
			{
				id: 'settings',
				label: 'Settings',
				entries: [
					{
						id: 'host',
						label: 'Host',
						entries: [
							{ id: 'one', label: 'One', kind: 'radio', checked: true, onchoose: onchoose.small },
							{ id: 'two', label: 'Two', kind: 'radio', checked: false, onchoose: onchoose.large },
							{ id: 'hint', label: 'Hint', kind: 'info', apart: true }
						]
					},
					{ id: 'plain', label: 'Plain', onchoose: onchoose.open },
					{ id: 'off', label: 'Off', disabled: true, entries: [{ id: 'never', label: 'Never' }] }
				]
			},
			{ id: 'help', label: 'Help', entries: [{ id: 'docs', label: 'Docs' }] }
		];
		const parent = () => screen.getByRole('menuitem', { name: 'Host' });
		const submenu = () => screen.findByRole('menu', { name: 'Host' });
		const openSettings = async () => {
			await fireEvent.click(title('Settings'));
			await waitFor(() => expect(parent()).toHaveFocus());
		};

		it('shows its entry with an arrow, and no submenu until it is opened', async () => {
			render(MenuBar, { menus: settings() });

			await openSettings();

			expect(parent()).toHaveAttribute('aria-haspopup', 'menu');
			expect(parent()).toHaveAttribute('aria-expanded', 'false');
			expect(parent().querySelector('svg')).not.toBeNull();
			expect(screen.queryByRole('menu', { name: 'Host' })).not.toBeInTheDocument();
		});

		it('opens on a click, beside the entry, with the focus on its first entry and the menu still open', async () => {
			render(MenuBar, { menus: settings() });
			await openSettings();

			await fireEvent.click(parent());

			const menu = await submenu();
			expect(parent()).toHaveAttribute('aria-expanded', 'true');
			expect(parent()).toHaveAttribute('aria-controls', menu.id);
			expect(menu).toHaveClass('absolute', 'z-40');
			expect(screen.getByRole('menu', { name: 'Settings' })).toBeInTheDocument();
			await waitFor(() => expect(screen.getByRole('menuitemradio', { name: 'One' })).toHaveFocus());
			expect(screen.getByRole('menuitemradio', { name: 'One' })).toBeChecked();
		});

		it('opens with Right or Enter on its entry', async () => {
			render(MenuBar, { menus: settings() });
			await openSettings();

			await key(parent(), 'ArrowRight');
			await submenu();
			await waitFor(() => expect(screen.getByRole('menuitemradio', { name: 'One' })).toHaveFocus());
			await key(screen.getByRole('menuitemradio', { name: 'One' }), 'ArrowLeft');
			await waitFor(() => expect(parent()).toHaveFocus());

			const notCancelled = await key(parent(), 'Enter');

			expect(notCancelled).toBe(false);
			await submenu();
			await waitFor(() => expect(screen.getByRole('menuitemradio', { name: 'One' })).toHaveFocus());
		});

		it('closes only itself on Left, and gives the focus back to its entry', async () => {
			render(MenuBar, { menus: settings() });
			await openSettings();
			await fireEvent.click(parent());
			await submenu();

			await key(screen.getByRole('menuitemradio', { name: 'Two' }), 'ArrowLeft');

			expect(screen.queryByRole('menu', { name: 'Host' })).not.toBeInTheDocument();
			expect(screen.getByRole('menu', { name: 'Settings' })).toBeInTheDocument();
			expect(parent()).toHaveFocus();
			expect(parent()).toHaveAttribute('aria-expanded', 'false');
		});

		it('closes only itself on Escape, and the menu on the next Escape', async () => {
			render(MenuBar, { menus: settings() });
			await openSettings();
			await fireEvent.click(parent());
			await submenu();

			await key(screen.getByRole('menuitemradio', { name: 'One' }), 'Escape');

			expect(screen.queryByRole('menu', { name: 'Host' })).not.toBeInTheDocument();
			expect(screen.getByRole('menu', { name: 'Settings' })).toBeInTheDocument();
			expect(parent()).toHaveFocus();
			await key(parent(), 'Escape');
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
			expect(title('Settings')).toHaveFocus();
		});

		it('goes to the next menu on Right from an entry without a submenu, and from an entry of the submenu', async () => {
			render(MenuBar, { menus: settings() });
			await openSettings();
			await key(parent(), 'ArrowDown');
			expect(screen.getByRole('menuitem', { name: 'Plain' })).toHaveFocus();

			await key(screen.getByRole('menuitem', { name: 'Plain' }), 'ArrowRight');

			expect(await screen.findByRole('menu', { name: 'Help' })).toBeInTheDocument();
			expect(screen.getAllByRole('menu')).toHaveLength(1);

			await key(title('Help'), 'ArrowLeft');
			await screen.findByRole('menu', { name: 'Settings' });
			await fireEvent.click(parent());
			await submenu();
			await key(screen.getByRole('menuitemradio', { name: 'One' }), 'ArrowRight');
			expect(await screen.findByRole('menu', { name: 'Help' })).toBeInTheDocument();
			expect(screen.queryByRole('menu', { name: 'Host' })).not.toBeInTheDocument();
		});

		it('goes to the menu before on Left from an entry that has no submenu open', async () => {
			render(MenuBar, { menus: settings() });
			await openSettings();

			await key(parent(), 'ArrowLeft');

			expect(await screen.findByRole('menu', { name: 'Help' })).toBeInTheDocument();
		});

		it('moves between its own entries with the arrow keys, Home and End, and skips the plain information', async () => {
			render(MenuBar, { menus: settings() });
			await openSettings();
			await fireEvent.click(parent());
			await submenu();
			const one = screen.getByRole('menuitemradio', { name: 'One' });
			const two = screen.getByRole('menuitemradio', { name: 'Two' });
			await waitFor(() => expect(one).toHaveFocus());

			await key(one, 'ArrowDown');
			expect(two).toHaveFocus();
			await key(two, 'ArrowDown');
			expect(one).toHaveFocus();
			await key(one, 'ArrowUp');
			expect(two).toHaveFocus();
			await key(two, 'Home');
			expect(one).toHaveFocus();
			await key(one, 'End');
			expect(two).toHaveFocus();
		});

		it('closes with its menu when the window loses the focus, and the focus goes to the title', async () => {
			render(MenuBar, { menus: settings() });
			await openSettings();
			await fireEvent.click(parent());
			await submenu();

			await fireEvent.blur(window);

			expect(screen.queryAllByRole('menu')).toHaveLength(0);
			expect(screen.getByRole('menuitem', { name: 'Settings' })).toHaveFocus();
		});

		it('closes only itself on Left when the pointer opened it and the focus is still on its entry', async () => {
			render(MenuBar, { menus: settings() });
			await openSettings();
			await fireEvent.pointerEnter(parent());
			await submenu();

			await key(parent(), 'ArrowLeft');

			expect(screen.queryByRole('menu', { name: 'Host' })).not.toBeInTheDocument();
			expect(screen.getByRole('menu', { name: 'Settings' })).toBeInTheDocument();
			expect(parent()).toHaveFocus();
		});

		it('closes only itself on Left when the pointer opened it after a hover from another menu, with the focus still on the title', async () => {
			const [settingsMenu, helpMenu] = settings();
			render(MenuBar, { menus: [helpMenu, settingsMenu] });
			await open('Help');
			await fireEvent.pointerEnter(title('Settings'));
			await screen.findByRole('menu', { name: 'Settings' });
			await fireEvent.pointerEnter(parent());
			await submenu();
			expect(title('Settings')).toHaveFocus();

			await key(title('Settings'), 'ArrowLeft');

			expect(screen.queryByRole('menu', { name: 'Host' })).not.toBeInTheDocument();
			expect(screen.getByRole('menu', { name: 'Settings' })).toBeInTheDocument();
			expect(parent()).toHaveFocus();
		});

		it('puts its radio entries in a group with the name of the submenu', async () => {
			render(MenuBar, { menus: settings() });
			await openSettings();
			await fireEvent.click(parent());
			await submenu();

			const group = screen.getByRole('group', { name: 'Host' });

			expect(within(group).getAllByRole('menuitemradio')).toHaveLength(2);
			expect(within(group).queryByRole('menuitem', { name: 'Hint' })).not.toBeInTheDocument();
		});

		it('opens when the pointer moves onto its entry, without taking the focus', async () => {
			render(MenuBar, { menus: settings() });
			await openSettings();

			await fireEvent.pointerEnter(parent());

			await submenu();
			expect(parent()).toHaveFocus();
		});

		it('stays open when the pointer leaves its entry on the way to it', async () => {
			render(MenuBar, { menus: settings() });
			await openSettings();
			await fireEvent.pointerEnter(parent());
			await submenu();

			await fireEvent.pointerLeave(parent());
			await fireEvent.pointerMove(screen.getByRole('menu', { name: 'Settings' }));
			await fireEvent.pointerEnter(screen.getByRole('menuitemradio', { name: 'Two' }));

			expect(screen.getByRole('menu', { name: 'Host' })).toBeInTheDocument();
		});

		it('closes when the pointer moves onto another entry of the menu', async () => {
			render(MenuBar, { menus: settings() });
			await openSettings();
			await fireEvent.pointerEnter(parent());
			await submenu();

			await fireEvent.pointerEnter(screen.getByRole('menuitem', { name: 'Plain' }));

			expect(screen.queryByRole('menu', { name: 'Host' })).not.toBeInTheDocument();
		});

		it('runs the entry that is chosen and closes everything, with the focus on the title', async () => {
			render(MenuBar, { menus: settings() });
			await openSettings();
			await fireEvent.click(parent());
			await submenu();

			await fireEvent.click(screen.getByRole('menuitemradio', { name: 'Two' }));

			expect(onchoose.large).toHaveBeenCalledOnce();
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
			expect(title('Settings')).toHaveFocus();
		});

		it('runs the entry with Enter, once', async () => {
			render(MenuBar, { menus: settings() });
			await openSettings();
			await fireEvent.click(parent());
			await submenu();

			await key(screen.getByRole('menuitemradio', { name: 'Two' }), 'Enter');

			expect(onchoose.large).toHaveBeenCalledOnce();
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('leaves a line of plain information alone', async () => {
			render(MenuBar, { menus: settings() });
			await openSettings();
			await fireEvent.click(parent());
			await submenu();

			await fireEvent.click(screen.getByRole('menuitem', { name: 'Hint' }));

			expect(screen.getByRole('menu', { name: 'Host' })).toBeInTheDocument();
			expect(screen.getByRole('menuitem', { name: 'Hint' })).toHaveAttribute(
				'aria-disabled',
				'true'
			);
		});

		it('is gone when another title opens its menu, or the press is outside the bar', async () => {
			render(MenuBar, { menus: settings() });
			await openSettings();
			await fireEvent.click(parent());
			await submenu();

			await fireEvent.pointerEnter(title('Help'));
			await screen.findByRole('menu', { name: 'Help' });
			expect(screen.queryByRole('menu', { name: 'Host' })).not.toBeInTheDocument();

			await fireEvent.click(title('Settings'));
			await fireEvent.click(parent());
			await submenu();
			await fireEvent.mouseDown(document.body);
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
			await fireEvent.click(title('Settings'));
			expect(screen.queryByRole('menu', { name: 'Host' })).not.toBeInTheDocument();
		});

		it('closes with the menu on Tab', async () => {
			render(MenuBar, { menus: settings() });
			await openSettings();
			await fireEvent.click(parent());
			await submenu();

			await key(screen.getByRole('menuitemradio', { name: 'One' }), 'Tab');

			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
			expect(title('Settings')).toHaveFocus();
		});

		describe('an entry that is disabled', () => {
			it('is greyed out, opens nothing and is skipped by the keys', async () => {
				render(MenuBar, { menus: settings() });
				await openSettings();
				const off = screen.getByRole('menuitem', { name: 'Off' });

				expect(off).toBeDisabled();
				await fireEvent.click(off);
				expect(screen.queryByRole('menu', { name: 'Off' })).not.toBeInTheDocument();
				await key(parent(), 'End');
				expect(screen.getByRole('menuitem', { name: 'Plain' })).toHaveFocus();
			});

			it('leaves the menu that holds only it open, with the focus on the title, and the keys going on', async () => {
				const menusWithOnlyThat: Menu[] = [
					{
						id: 'settings',
						label: 'Settings',
						entries: [
							{ id: 'off', label: 'Off', disabled: true, entries: [{ id: 'a', label: 'A' }] }
						]
					},
					{ id: 'help', label: 'Help', entries: [{ id: 'docs', label: 'Docs' }] }
				];
				render(MenuBar, { menus: menusWithOnlyThat });

				await fireEvent.click(title('Settings'));

				expect(await screen.findByRole('menu', { name: 'Settings' })).toBeInTheDocument();
				expect(screen.getByRole('menuitem', { name: 'Off' })).toBeDisabled();
				expect(title('Settings')).toHaveFocus();
				await key(title('Settings'), 'ArrowRight');
				expect(await screen.findByRole('menu', { name: 'Help' })).toBeInTheDocument();
			});
		});

		describe('in a small window', () => {
			const rects = (
				anchor: { left: number; right: number; top: number },
				size: { width: number; height: number }
			) =>
				vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (
					this: Element
				) {
					const box = (left: number, top: number, width: number, height: number) =>
						({
							left,
							top,
							width,
							height,
							right: left + width,
							bottom: top + height,
							x: left,
							y: top,
							toJSON: () => ({})
						}) as DOMRect;
					if (this.hasAttribute('data-submenu-parent'))
						return box(anchor.left, anchor.top, anchor.right - anchor.left, 28);
					if (this.getAttribute('data-level') === 'sub') {
						const { maxWidth, maxHeight } = (this as HTMLElement).style;
						return box(
							0,
							0,
							Math.min(size.width, parseFloat(maxWidth) || Infinity),
							Math.min(size.height, parseFloat(maxHeight) || Infinity)
						);
					}
					if (this.hasAttribute('data-menu')) return box(10, 10, 60, 28);
					return box(0, 0, 0, 0);
				});

			const openAt = async () => {
				render(MenuBar, { menus: settings() });
				await openSettings();
				await fireEvent.click(parent());
				return submenu();
			};

			it('opens to the right of its entry when there is room', async () => {
				vi.spyOn(window, 'innerWidth', 'get').mockReturnValue(1000);
				vi.spyOn(window, 'innerHeight', 'get').mockReturnValue(800);
				rects({ left: 200, right: 300, top: 50 }, { width: 150, height: 80 });

				const menu = await openAt();

				expect(menu.style.left).toBe('290px');
				expect(menu.style.top).toBe('36px');
			});

			it('opens to the left of its entry when there is no room on the right', async () => {
				vi.spyOn(window, 'innerWidth', 'get').mockReturnValue(400);
				vi.spyOn(window, 'innerHeight', 'get').mockReturnValue(800);
				rects({ left: 200, right: 300, top: 50 }, { width: 150, height: 80 });

				const menu = await openAt();

				expect(menu.style.left).toBe('40px');
			});

			it('leaves the start of the other entries free when there is room on neither side', async () => {
				vi.spyOn(window, 'innerWidth', 'get').mockReturnValue(320);
				vi.spyOn(window, 'innerHeight', 'get').mockReturnValue(240);
				rects({ left: 9, right: 231, top: 50 }, { width: 290, height: 80 });

				const menu = await openAt();

				expect(menu.style.maxWidth).toBe('231px');
				expect(menu.style.left).toBe('71px');
			});

			it('is no wider than it has to be when it lies over its menu', async () => {
				vi.spyOn(window, 'innerWidth', 'get').mockReturnValue(320);
				vi.spyOn(window, 'innerHeight', 'get').mockReturnValue(240);
				rects({ left: 9, right: 231, top: 50 }, { width: 224, height: 80 });

				const menu = await openAt();

				expect(menu.style.left).toBe('78px');
			});

			it('leaves the end of the entries free where its menu is on the right', async () => {
				vi.spyOn(window, 'innerWidth', 'get').mockReturnValue(320);
				vi.spyOn(window, 'innerHeight', 'get').mockReturnValue(800);
				rects({ left: 100, right: 300, top: 50 }, { width: 250, height: 80 });

				const menu = await openAt();

				expect(menu.style.maxWidth).toBe('220px');
				expect(menu.style.left).toBe('-2px');
			});

			it.each([
				{ place: 'below its entry', entryTop: 50, height: 80, top: 78, shown: 80 },
				{
					place: 'above it, when it fits only there',
					entryTop: 160,
					height: 100,
					top: 60,
					shown: 100
				},
				{
					place: 'below it, as far as there is room',
					entryTop: 90,
					height: 200,
					top: 118,
					shown: 114
				},
				{ place: 'above it, with more room there', entryTop: 140, height: 200, top: 8, shown: 132 }
			])(
				'never lies over its own entry without room beside it: $place',
				async ({ entryTop, height, top, shown }) => {
					vi.spyOn(window, 'innerWidth', 'get').mockReturnValue(320);
					vi.spyOn(window, 'innerHeight', 'get').mockReturnValue(240);
					rects({ left: 9, right: 231, top: entryTop }, { width: 290, height });

					const menu = await openAt();

					expect(menu.style.top).toBe(`${top - 10}px`);
					expect(menu.getBoundingClientRect().height).toBe(shown);
					expect(menu.style.left).toBe('71px');
				}
			);

			it('goes back beside its entry, at its own size, when the window grows', async () => {
				const innerWidth = vi.spyOn(window, 'innerWidth', 'get').mockReturnValue(320);
				vi.spyOn(window, 'innerHeight', 'get').mockReturnValue(800);
				rects({ left: 9, right: 231, top: 50 }, { width: 290, height: 80 });
				const menu = await openAt();

				innerWidth.mockReturnValue(1000);
				await fireEvent(window, new Event('resize'));

				expect(menu.style.maxWidth).toBe('');
				expect(menu.style.maxHeight).toBe('');
				expect(menu.style.left).toBe('221px');
				expect(menu.style.top).toBe('36px');
			});

			it('moves up until it is inside the window when it reaches past the bottom edge', async () => {
				vi.spyOn(window, 'innerWidth', 'get').mockReturnValue(1000);
				vi.spyOn(window, 'innerHeight', 'get').mockReturnValue(200);
				rects({ left: 200, right: 300, top: 150 }, { width: 150, height: 100 });

				const menu = await openAt();

				expect(menu.style.top).toBe('82px');
			});

			it('can be scrolled when it is taller than the window', async () => {
				const menu = await openAt();

				expect(menu).toHaveClass('overflow-y-auto');
				expect(menu.className).toMatch(/max-h-\[calc\(100vh-/);
				expect(menu.className).toMatch(/max-w-\[calc\(100vw-/);
			});
		});
	});
});
