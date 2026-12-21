import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import english from '../../messages/en.json';
import dutch from '../../messages/nl.json';
import HostMenuBar from './HostMenuBar.svelte';

const { openHelpLink, openLogsFolder } = vi.hoisted(() => ({
	openHelpLink: vi.fn(),
	openLogsFolder: vi.fn()
}));

vi.mock('./bindings', () => ({ commands: { openHelpLink, openLogsFolder } }));

const title = (name: string) => screen.getByRole('menuitem', { name });
const openMenu = async (name: string) => {
	await fireEvent.click(title(name));
	return screen.findByRole('menu', { name });
};
const item = (name: string) => within(screen.getByRole('menu')).getByRole('menuitem', { name });
const itemTexts = () =>
	within(screen.getByRole('menu'))
		.getAllByRole('menuitem')
		.map((entry) => entry.textContent?.trim());

describe('HostMenuBar', () => {
	beforeEach(() => {
		openHelpLink.mockReset();
		openHelpLink.mockResolvedValue(null);
		openLogsFolder.mockReset();
		openLogsFolder.mockResolvedValue(null);
	});

	afterEach(() => {
		vi.restoreAllMocks();
	});

	describe('the Help menu', () => {
		it('shows only its title until it is opened', () => {
			render(HostMenuBar, { version: '1.2.3' });

			expect(title('Help')).toHaveAttribute('aria-expanded', 'false');
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('lists the version and the four ways to get help', async () => {
			render(HostMenuBar, { version: '1.2.3' });

			await openMenu('Help');

			expect(title('Help')).toHaveAttribute('aria-expanded', 'true');
			expect(itemTexts()).toEqual([
				'Version 1.2.3',
				'Documentation',
				'Report an issue',
				'Check for updates',
				'Open logs folder'
			]);
		});

		it('leaves the version as plain information', async () => {
			render(HostMenuBar, { version: '1.2.3' });
			await openMenu('Help');

			await fireEvent.click(item('Version 1.2.3'));

			expect(item('Version 1.2.3')).toHaveAttribute('aria-disabled', 'true');
			expect(openHelpLink).not.toHaveBeenCalled();
			expect(openLogsFolder).not.toHaveBeenCalled();
			expect(screen.getByRole('menu')).toBeInTheDocument();
		});

		it('keeps the row of the version when the version is not known', async () => {
			render(HostMenuBar, { version: '' });

			await openMenu('Help');

			expect(within(screen.getByRole('menu')).getAllByRole('menuitem')).toHaveLength(5);
		});

		it('follows a version that arrives while the menu is open', async () => {
			const { rerender } = render(HostMenuBar, { version: '' });
			await openMenu('Help');

			await rerender({ version: '1.2.3' });

			expect(item('Version 1.2.3')).toBeInTheDocument();
		});

		it.each([
			['Documentation', 'documentation'],
			['Report an issue', 'reportIssue'],
			['Check for updates', 'releases']
		])('opens the %s page through the host', async (name, link) => {
			render(HostMenuBar, { version: '1.2.3' });
			await openMenu('Help');

			await fireEvent.click(item(name));

			expect(openHelpLink).toHaveBeenCalledExactlyOnceWith(link);
			expect(openLogsFolder).not.toHaveBeenCalled();
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('opens the logs folder through the host', async () => {
			render(HostMenuBar, { version: '1.2.3' });
			await openMenu('Help');

			await fireEvent.click(item('Open logs folder'));

			expect(openLogsFolder).toHaveBeenCalledOnce();
			expect(openHelpLink).not.toHaveBeenCalled();
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('puts the focus on the first action when it opens', async () => {
			render(HostMenuBar, { version: '1.2.3' });

			await openMenu('Help');

			await waitFor(() => expect(item('Documentation')).toHaveFocus());
		});

		it('warns and carries on when the host cannot open a page', async () => {
			const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
			openHelpLink.mockRejectedValue(new Error('no browser'));
			render(HostMenuBar, { version: '1.2.3' });
			await openMenu('Help');

			await fireEvent.click(item('Documentation'));

			await waitFor(() => expect(warn).toHaveBeenCalled());
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('warns and carries on when the host cannot open the logs folder', async () => {
			const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
			openLogsFolder.mockRejectedValue(new Error('no file manager'));
			render(HostMenuBar, { version: '1.2.3' });
			await openMenu('Help');

			await fireEvent.click(item('Open logs folder'));

			await waitFor(() => expect(warn).toHaveBeenCalled());
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('speaks Dutch on a Dutch system', async () => {
			vi.spyOn(navigator, 'languages', 'get').mockReturnValue(['nl-NL']);
			render(HostMenuBar, { version: '1.2.3' });

			await fireEvent.click(title('Help'));

			expect(itemTexts()).toEqual([
				'Versie 1.2.3',
				'Documentatie',
				'Een probleem melden',
				'Controleren op updates',
				'Logmap openen'
			]);
		});
	});

	it('has a Dutch text for every English one of the menus', () => {
		const menuKeys = (messages: Record<string, unknown>) =>
			Object.keys(messages)
				.filter((key) => /^(help|menu)_/.test(key))
				.sort();

		expect(menuKeys(english).length).toBeGreaterThan(0);
		expect(menuKeys(dutch)).toEqual(menuKeys(english));
	});
});
