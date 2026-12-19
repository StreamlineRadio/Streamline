import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import english from '../../messages/en.json';
import dutch from '../../messages/nl.json';
import HelpMenu from './HelpMenu.svelte';

const { openHelpLink, openLogsFolder } = vi.hoisted(() => ({
	openHelpLink: vi.fn(),
	openLogsFolder: vi.fn()
}));

vi.mock('./bindings', () => ({ commands: { openHelpLink, openLogsFolder } }));

const helpButton = () => screen.getByRole('button', { name: 'Help' });
const openMenu = async () => {
	await fireEvent.click(helpButton());
	return screen.findByRole('menu');
};
const item = (name: string) => screen.getByRole('menuitem', { name });

describe('HelpMenu', () => {
	beforeEach(() => {
		openHelpLink.mockReset();
		openHelpLink.mockResolvedValue(null);
		openLogsFolder.mockReset();
		openLogsFolder.mockResolvedValue(null);
	});

	afterEach(() => {
		vi.restoreAllMocks();
	});

	it('shows only the Help button until it is opened', () => {
		render(HelpMenu, { version: '1.2.3' });

		expect(helpButton()).toHaveAttribute('aria-expanded', 'false');
		expect(screen.queryByRole('menu')).not.toBeInTheDocument();
	});

	it('lists the version and the four ways to get help', async () => {
		render(HelpMenu, { version: '1.2.3' });

		await openMenu();

		expect(helpButton()).toHaveAttribute('aria-expanded', 'true');
		expect(screen.getAllByRole('menuitem').map((entry) => entry.textContent?.trim())).toEqual([
			'Version 1.2.3',
			'Documentation',
			'Report an issue',
			'Check for updates',
			'Open logs folder'
		]);
	});

	it('leaves the version as plain information', async () => {
		render(HelpMenu, { version: '1.2.3' });
		await openMenu();

		await fireEvent.click(item('Version 1.2.3'));

		expect(item('Version 1.2.3')).toHaveAttribute('aria-disabled', 'true');
		expect(openHelpLink).not.toHaveBeenCalled();
		expect(openLogsFolder).not.toHaveBeenCalled();
		expect(screen.getByRole('menu')).toBeInTheDocument();
	});

	it('keeps the row of the version when the version is not known', async () => {
		render(HelpMenu, { version: '' });

		await openMenu();

		expect(screen.getAllByRole('menuitem')).toHaveLength(5);
	});

	it.each([
		['Documentation', 'documentation'],
		['Report an issue', 'reportIssue'],
		['Check for updates', 'releases']
	])('opens the %s page through the host', async (name, link) => {
		render(HelpMenu, { version: '1.2.3' });
		await openMenu();

		await fireEvent.click(item(name));

		expect(openHelpLink).toHaveBeenCalledExactlyOnceWith(link);
		expect(openLogsFolder).not.toHaveBeenCalled();
	});

	it('opens the logs folder through the host', async () => {
		render(HelpMenu, { version: '1.2.3' });
		await openMenu();

		await fireEvent.click(item('Open logs folder'));

		expect(openLogsFolder).toHaveBeenCalledOnce();
		expect(openHelpLink).not.toHaveBeenCalled();
	});

	it('closes after an action and gives the focus back to the Help button', async () => {
		render(HelpMenu, { version: '1.2.3' });
		await openMenu();

		await fireEvent.click(item('Documentation'));

		expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		expect(helpButton()).toHaveFocus();
	});

	it('closes again when the Help button is pressed again', async () => {
		render(HelpMenu, { version: '1.2.3' });
		await openMenu();

		await fireEvent.click(helpButton());

		expect(screen.queryByRole('menu')).not.toBeInTheDocument();
	});

	it('puts the focus on the first action when it opens', async () => {
		render(HelpMenu, { version: '1.2.3' });

		await openMenu();

		await waitFor(() => expect(item('Documentation')).toHaveFocus());
	});

	it('moves between the actions with the arrow keys, around the ends, skipping the version', async () => {
		render(HelpMenu, { version: '1.2.3' });
		const menu = await openMenu();
		await waitFor(() => expect(item('Documentation')).toHaveFocus());

		await fireEvent.keyDown(menu, { key: 'ArrowDown' });
		expect(item('Report an issue')).toHaveFocus();

		await fireEvent.keyDown(menu, { key: 'End' });
		expect(item('Open logs folder')).toHaveFocus();

		await fireEvent.keyDown(menu, { key: 'ArrowDown' });
		expect(item('Documentation')).toHaveFocus();

		await fireEvent.keyDown(menu, { key: 'ArrowUp' });
		expect(item('Open logs folder')).toHaveFocus();

		await fireEvent.keyDown(menu, { key: 'Home' });
		expect(item('Documentation')).toHaveFocus();
	});

	it('closes on Escape and gives the focus back to the Help button', async () => {
		render(HelpMenu, { version: '1.2.3' });
		await openMenu();

		await fireEvent.keyDown(item('Documentation'), { key: 'Escape' });

		expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		expect(helpButton()).toHaveFocus();
	});

	it('closes when the user tabs out of it', async () => {
		render(HelpMenu, { version: '1.2.3' });
		const menu = await openMenu();

		await fireEvent.keyDown(menu, { key: 'Tab' });

		expect(screen.queryByRole('menu')).not.toBeInTheDocument();
	});

	it('closes on a click anywhere outside it', async () => {
		render(HelpMenu, { version: '1.2.3' });
		await openMenu();

		await fireEvent.mouseDown(document.body);

		expect(screen.queryByRole('menu')).not.toBeInTheDocument();
	});

	it('stays open on a click inside it that is no action', async () => {
		render(HelpMenu, { version: '1.2.3' });
		await openMenu();

		await fireEvent.mouseDown(item('Version 1.2.3'));

		expect(screen.getByRole('menu')).toBeInTheDocument();
	});

	it('warns and carries on when the host cannot open a page', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		openHelpLink.mockRejectedValue(new Error('no browser'));
		render(HelpMenu, { version: '1.2.3' });
		await openMenu();

		await fireEvent.click(item('Documentation'));

		await waitFor(() => expect(warn).toHaveBeenCalled());
		expect(screen.queryByRole('menu')).not.toBeInTheDocument();
	});

	it('warns and carries on when the host cannot open the logs folder', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		openLogsFolder.mockRejectedValue(new Error('no file manager'));
		render(HelpMenu, { version: '1.2.3' });
		await openMenu();

		await fireEvent.click(item('Open logs folder'));

		await waitFor(() => expect(warn).toHaveBeenCalled());
		expect(screen.queryByRole('menu')).not.toBeInTheDocument();
	});

	it('follows a version that arrives while the menu is open', async () => {
		const { rerender } = render(HelpMenu, { version: '' });
		await openMenu();

		await rerender({ version: '1.2.3' });

		expect(item('Version 1.2.3')).toBeInTheDocument();
	});

	it('speaks Dutch on a Dutch system', async () => {
		vi.spyOn(navigator, 'languages', 'get').mockReturnValue(['nl-NL']);
		render(HelpMenu, { version: '1.2.3' });

		await fireEvent.click(screen.getByRole('button', { name: 'Help' }));

		expect(screen.getAllByRole('menuitem').map((entry) => entry.textContent?.trim())).toEqual([
			'Versie 1.2.3',
			'Documentatie',
			'Een probleem melden',
			'Controleren op updates',
			'Logmap openen'
		]);
	});

	it('has a Dutch text for every English one', () => {
		const helpKeys = (messages: Record<string, unknown>) =>
			Object.keys(messages)
				.filter((key) => key.startsWith('help_'))
				.sort();

		expect(helpKeys(english).length).toBeGreaterThan(0);
		expect(helpKeys(dutch)).toEqual(helpKeys(english));
	});
});
