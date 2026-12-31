import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import type { ComponentProps } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import english from '../../messages/en.json';
import dutch from '../../messages/nl.json';
import HostMenuBar from './HostMenuBar.svelte';

const { audioHosts, openHelpLink, openLogsFolder, pluginInstallPick, settingsSet } = vi.hoisted(
	() => ({
		audioHosts: vi.fn(),
		pluginInstallPick: vi.fn(async () => null),
		openHelpLink: vi.fn(),
		openLogsFolder: vi.fn(),
		settingsSet: vi.fn()
	})
);

vi.mock('./bindings', () => ({
	commands: { audioHosts, openHelpLink, openLogsFolder, pluginInstallPick, settingsSet }
}));

const OPEN = { isInput: false, isThere: true, isPluggedIn: true, bufferFrames: 256 };
const SPEAKERS = { id: 'host:speakers', name: 'Speakers', ...OPEN };
const HEADSET = { id: 'host:headset', name: 'Headset', ...OPEN };
const GONE = { isThere: false, isPluggedIn: false, bufferFrames: null };

const props = (overrides: Partial<ComponentProps<typeof HostMenuBar>> = {}) => ({
	audioClock: 'auto',
	clockDevices: [SPEAKERS],
	audioBuffer: 256,
	audioHost: 'auto' as const,
	snapWindows: true,
	askBeforeClosing: true,
	dmabufRenderer: false,
	version: '1.2.3',
	backgroundModules: [],
	plugins: [],
	modules: [],
	layouts: [],
	onbringwindowsintoview: vi.fn(),
	onopensettings: vi.fn(),
	onremoveplugin: vi.fn(),
	onaddmodule: vi.fn(),
	onswitchlayout: vi.fn(),
	...overrides
});

const WEBKITGTK_USER_AGENT =
	'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/19.0 Safari/605.1.15';
const OTHER_USER_AGENTS = {
	Windows:
		'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36 Edg/140.0.0.0',
	macOS: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko)'
};
const runOn = (userAgent: string) =>
	vi.spyOn(navigator, 'userAgent', 'get').mockReturnValue(userAgent);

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
	it('lets the user pick a plugin from Settings', async () => {
		render(HostMenuBar, props());
		await openMenu('Settings');

		await fireEvent.click(item('Install plugin…'));

		expect(pluginInstallPick).toHaveBeenCalledOnce();
	});

	beforeEach(() => {
		runOn(WEBKITGTK_USER_AGENT);
		audioHosts.mockReset();
		audioHosts.mockResolvedValue(['auto', 'pipewire', 'pulseaudio', 'alsa']);
		settingsSet.mockReset();
		settingsSet.mockResolvedValue(null);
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
			render(HostMenuBar, props());

			expect(title('Help')).toHaveAttribute('aria-expanded', 'false');
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('lists the version and the four ways to get help', async () => {
			render(HostMenuBar, props());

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
			render(HostMenuBar, props());
			await openMenu('Help');

			await fireEvent.click(item('Version 1.2.3'));

			expect(item('Version 1.2.3')).toHaveAttribute('aria-disabled', 'true');
			expect(openHelpLink).not.toHaveBeenCalled();
			expect(openLogsFolder).not.toHaveBeenCalled();
			expect(screen.getByRole('menu')).toBeInTheDocument();
		});

		it('keeps the row of the version when the version is not known', async () => {
			render(HostMenuBar, props({ version: '' }));

			await openMenu('Help');

			expect(within(screen.getByRole('menu')).getAllByRole('menuitem')).toHaveLength(5);
		});

		it('follows a version that arrives while the menu is open', async () => {
			const { rerender } = render(HostMenuBar, props({ version: '' }));
			await openMenu('Help');

			await rerender(props({ version: '1.2.3' }));

			expect(item('Version 1.2.3')).toBeInTheDocument();
		});

		it.each([
			['Documentation', 'documentation'],
			['Report an issue', 'reportIssue'],
			['Check for updates', 'releases']
		])('opens the %s page through the host', async (name, link) => {
			render(HostMenuBar, props());
			await openMenu('Help');

			await fireEvent.click(item(name));

			expect(openHelpLink).toHaveBeenCalledExactlyOnceWith(link);
			expect(openLogsFolder).not.toHaveBeenCalled();
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('opens the logs folder through the host', async () => {
			render(HostMenuBar, props());
			await openMenu('Help');

			await fireEvent.click(item('Open logs folder'));

			expect(openLogsFolder).toHaveBeenCalledOnce();
			expect(openHelpLink).not.toHaveBeenCalled();
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('puts the focus on the first action when it opens', async () => {
			render(HostMenuBar, props());

			await openMenu('Help');

			await waitFor(() => expect(item('Documentation')).toHaveFocus());
		});

		it('warns and carries on when the host cannot open a page', async () => {
			const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
			openHelpLink.mockRejectedValue(new Error('no browser'));
			render(HostMenuBar, props());
			await openMenu('Help');

			await fireEvent.click(item('Documentation'));

			await waitFor(() => expect(warn).toHaveBeenCalled());
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('warns and carries on when the host cannot open the logs folder', async () => {
			const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
			openLogsFolder.mockRejectedValue(new Error('no file manager'));
			render(HostMenuBar, props());
			await openMenu('Help');

			await fireEvent.click(item('Open logs folder'));

			await waitFor(() => expect(warn).toHaveBeenCalled());
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('speaks Dutch on a Dutch system', async () => {
			vi.spyOn(navigator, 'languages', 'get').mockReturnValue(['nl-NL']);
			render(HostMenuBar, props());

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

	describe('the Modules menu', () => {
		const size = { width: 480, height: 208 };
		const modules = [
			{ id: 'streamline.deck', name: 'Deck', size },
			{ id: 'com.alice.jingles', name: 'Jingles', size }
		];
		const textsIn = (menu: HTMLElement) =>
			within(menu)
				.getAllByRole('menuitem')
				.map((entry) => entry.textContent?.trim());
		const openAddWindow = async () => {
			await openMenu('Modules');
			await fireEvent.click(item('Add new window'));
			return screen.findByRole('menu', { name: 'Add new window' });
		};
		const moduleItem = (submenu: HTMLElement, name: string) =>
			within(submenu).getByRole('menuitem', { name });

		it('has one item, which has a submenu', async () => {
			render(HostMenuBar, props({ modules }));

			const menu = await openMenu('Modules');

			expect(textsIn(menu)).toEqual(['Add new window']);
			expect(item('Add new window')).toHaveAttribute('aria-haspopup', 'menu');
			await waitFor(() => expect(item('Add new window')).toHaveFocus());
		});

		it('lists the modules in the submenu in the order it gets them, each with a plus', async () => {
			render(HostMenuBar, props({ modules }));

			const submenu = await openAddWindow();

			expect(textsIn(submenu)).toEqual(['Deck', 'Jingles']);
			for (const entry of within(submenu).getAllByRole('menuitem')) {
				expect(entry.querySelector('svg[data-icon="plus"]')).toHaveAttribute('aria-hidden', 'true');
			}
			await waitFor(() => expect(moduleItem(submenu, 'Deck')).toHaveFocus());
		});

		it('adds the module the user chooses, and closes', async () => {
			const onaddmodule = vi.fn();
			render(HostMenuBar, props({ modules, onaddmodule }));
			const submenu = await openAddWindow();

			await fireEvent.click(moduleItem(submenu, 'Jingles'));

			expect(onaddmodule).toHaveBeenCalledExactlyOnceWith(modules[1]);
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('says so in the submenu when there is no module to add', async () => {
			render(HostMenuBar, props());

			const submenu = await openAddWindow();

			expect(textsIn(submenu)).toEqual(['There are no modules to add']);
			expect(moduleItem(submenu, 'There are no modules to add')).toHaveAttribute(
				'aria-disabled',
				'true'
			);
		});
	});

	describe('the question before closing a window', () => {
		const askItem = () =>
			screen.getByRole('menuitemcheckbox', { name: 'Ask before closing a window' });

		it.each([true, false])('shows whether it is on, and turns it around: %s', async (isOn) => {
			render(HostMenuBar, props({ askBeforeClosing: isOn }));
			await openMenu('View');
			expect(askItem()).toHaveAttribute('aria-checked', String(isOn));

			await fireEvent.click(askItem());

			expect(settingsSet).toHaveBeenCalledExactlyOnceWith('ui.askBeforeClosingWindow', !isOn);
		});
	});

	describe('the Settings menu', () => {
		const audioHostItem = () => screen.getByRole('menuitem', { name: 'Audio host' });
		const radio = (name: string) => screen.getByRole('menuitemradio', { name });
		const radioTexts = () =>
			within(screen.getByRole('menu', { name: 'Audio host' }))
				.getAllByRole('menuitemradio')
				.map((entry) => entry.textContent?.trim());
		const hostsAreKnown = async () => {
			await vi.waitFor(() => expect(audioHosts).toHaveBeenCalled());
			await new Promise((resolve) => setTimeout(resolve, 0));
		};
		const openAudioHost = async () => {
			await openMenu('Settings');
			await fireEvent.click(audioHostItem());
			return screen.findByRole('menu', { name: 'Audio host' });
		};

		it('is the first title of the bar, before View, Modules and Help', async () => {
			render(HostMenuBar, props());
			await hostsAreKnown();

			expect(screen.getAllByRole('menuitem').map((entry) => entry.textContent?.trim())).toEqual([
				'Settings',
				'View',
				'Modules',
				'Help'
			]);
		});

		it('opens a submenu with Audio host', async () => {
			render(HostMenuBar, props());
			await hostsAreKnown();

			await openMenu('Settings');

			expect(audioHostItem()).toHaveAttribute('aria-haspopup', 'menu');
			expect(audioHostItem()).toBeEnabled();
		});

		it.each(Object.entries(OTHER_USER_AGENTS))(
			'has no Graphics on %s, where the web view has no DMABUF renderer to switch',
			async (_system, userAgent) => {
				runOn(userAgent);
				render(HostMenuBar, props());
				await hostsAreKnown();

				await openMenu('Settings');

				expect(
					within(screen.getByRole('menu', { name: 'Settings' }))
						.getAllByRole('menuitem')
						.map((entry) => entry.textContent?.trim())
				).toEqual([
					'Install plugin…',
					'Remove plugin',
					'Modules without a window',
					'Audio host',
					'Audio clock',
					'Audio buffer'
				]);
				expect(screen.queryByRole('menuitem', { name: 'Graphics' })).not.toBeInTheDocument();
				expect(screen.queryByRole('menuitemcheckbox')).not.toBeInTheDocument();
				expect(screen.queryByRole('separator')).not.toBeInTheDocument();
			}
		);

		describe('the plugins to remove', () => {
			const entry = () => screen.getByRole('menuitem', { name: 'Remove plugin' });

			it('are greyed out while none is installed', async () => {
				render(HostMenuBar, props());
				await openMenu('Settings');

				expect(entry()).toBeDisabled();
			});

			it('ask about the one that the user chooses', async () => {
				const onremoveplugin = vi.fn();
				const plugins = [
					{ moduleId: 'com.alice.logger', name: 'Logger' },
					{ moduleId: 'com.example.hello', name: 'Hello' }
				];
				render(HostMenuBar, props({ plugins, onremoveplugin }));
				await openMenu('Settings');

				await fireEvent.click(entry());
				const submenu = await screen.findByRole('menu', { name: 'Remove plugin' });
				await fireEvent.click(within(submenu).getByRole('menuitem', { name: 'Hello' }));

				expect(onremoveplugin).toHaveBeenCalledExactlyOnceWith('com.example.hello');
			});
		});

		describe('the modules without a window', () => {
			const entry = () => screen.getByRole('menuitem', { name: 'Modules without a window' });

			it('are greyed out while there are none with settings', async () => {
				render(HostMenuBar, props());
				await openMenu('Settings');

				expect(entry()).toBeDisabled();
			});

			it('open their settings', async () => {
				const onopensettings = vi.fn();
				const backgroundModules = [
					{ moduleId: 'com.alice.logger', name: 'Logger' },
					{ moduleId: 'com.example.hello', name: 'Hello' }
				];
				render(HostMenuBar, props({ backgroundModules, onopensettings }));
				await openMenu('Settings');

				await fireEvent.click(entry());
				const submenu = await screen.findByRole('menu', { name: 'Modules without a window' });
				await fireEvent.click(within(submenu).getByRole('menuitem', { name: 'Hello' }));

				expect(onopensettings).toHaveBeenCalledExactlyOnceWith('com.example.hello');
				expect(screen.queryByRole('menu')).not.toBeInTheDocument();
			});
		});

		describe('the Graphics submenu, on Linux', () => {
			const graphicsItem = () => screen.getByRole('menuitem', { name: 'Graphics' });
			const openGraphics = async () => {
				await openMenu('Settings');
				await fireEvent.click(graphicsItem());
				return screen.findByRole('menu', { name: 'Graphics' });
			};
			const dmabufItem = () =>
				within(screen.getByRole('menu', { name: 'Graphics' })).getByRole('menuitemcheckbox', {
					name: 'Share graphics memory with the GPU (DMABUF)'
				});

			it('is a submenu above Audio host, and the DMABUF renderer item is not in the Settings menu itself', async () => {
				render(HostMenuBar, props());
				await hostsAreKnown();

				await openMenu('Settings');

				const menu = screen.getByRole('menu', { name: 'Settings' });
				expect(
					within(menu)
						.getAllByRole('menuitem')
						.map((entry) => entry.textContent?.trim())
				).toEqual([
					'Install plugin…',
					'Remove plugin',
					'Modules without a window',
					'Graphics',
					'Audio host',
					'Audio clock',
					'Audio buffer'
				]);
				expect(graphicsItem()).toHaveAttribute('aria-haspopup', 'menu');
				expect(graphicsItem()).toBeEnabled();
				expect(within(menu).queryByRole('menuitemcheckbox')).not.toBeInTheDocument();
				expect(within(menu).queryByRole('separator')).not.toBeInTheDocument();
			});

			it('holds the item, with a note under it that says what it costs and that it needs a restart', async () => {
				render(HostMenuBar, props());
				await hostsAreKnown();

				const submenu = await openGraphics();

				const entries = [...submenu.querySelectorAll('[role^="menuitem"]')];
				expect(entries.map((entry) => entry.textContent?.trim())).toEqual([
					'Share graphics memory with the GPU (DMABUF)',
					'Uses more memory and can show blank windows on some graphics drivers. Takes effect after you restart Streamline.'
				]);
				expect(entries[1]).toHaveAttribute('aria-disabled', 'true');
				expect(entries[1].previousElementSibling).toHaveAttribute('role', 'separator');
			});

			it('puts the focus on the item when it opens with the keyboard', async () => {
				render(HostMenuBar, props());
				await hostsAreKnown();
				await openMenu('Settings');
				await waitFor(() => expect(item('Install plugin…')).toHaveFocus());
				await fireEvent.keyDown(item('Install plugin…'), { key: 'ArrowDown' });
				await waitFor(() => expect(graphicsItem()).toHaveFocus());

				await fireEvent.keyDown(graphicsItem(), { key: 'ArrowRight' });

				await screen.findByRole('menu', { name: 'Graphics' });
				await waitFor(() => expect(dmabufItem()).toHaveFocus());
			});

			it('is off while the setting is off, which is how the app starts', async () => {
				render(HostMenuBar, props({ dmabufRenderer: false }));
				await hostsAreKnown();

				await openGraphics();

				expect(dmabufItem()).not.toBeChecked();
			});

			it('is on while the setting is on', async () => {
				render(HostMenuBar, props({ dmabufRenderer: true }));
				await hostsAreKnown();

				await openGraphics();

				expect(dmabufItem()).toBeChecked();
			});

			it('turns the setting on, and closes', async () => {
				render(HostMenuBar, props({ dmabufRenderer: false }));
				await hostsAreKnown();
				await openGraphics();

				await fireEvent.click(dmabufItem());

				expect(settingsSet).toHaveBeenCalledExactlyOnceWith('ui.dmabufRenderer', true);
				expect(screen.queryByRole('menu')).not.toBeInTheDocument();
			});

			it('turns the setting off', async () => {
				render(HostMenuBar, props({ dmabufRenderer: true }));
				await hostsAreKnown();
				await openGraphics();

				await fireEvent.click(dmabufItem());

				expect(settingsSet).toHaveBeenCalledExactlyOnceWith('ui.dmabufRenderer', false);
			});

			it('keeps showing the stored value, since the change only applies at the next start', async () => {
				const { rerender } = render(HostMenuBar, props({ dmabufRenderer: false }));
				await hostsAreKnown();
				await openGraphics();

				await rerender(props({ dmabufRenderer: true }));

				expect(dmabufItem()).toBeChecked();
			});

			it('warns and carries on when the host does not take the change', async () => {
				const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
				settingsSet.mockRejectedValue(new Error('no IPC'));
				render(HostMenuBar, props());
				await hostsAreKnown();
				await openGraphics();

				await fireEvent.click(dmabufItem());

				await waitFor(() =>
					expect(warn).toHaveBeenCalledWith(
						'cannot save the DMABUF renderer setting',
						new Error('no IPC')
					)
				);
				expect(screen.queryByRole('menu')).not.toBeInTheDocument();
			});

			it('speaks Dutch on a Dutch system', async () => {
				vi.spyOn(navigator, 'languages', 'get').mockReturnValue(['nl-NL']);
				render(HostMenuBar, props());
				await hostsAreKnown();

				await fireEvent.click(title('Instellingen'));
				await fireEvent.click(screen.getByRole('menuitem', { name: 'Grafisch' }));

				const submenu = await screen.findByRole('menu', { name: 'Grafisch' });
				expect(
					within(submenu).getByRole('menuitemcheckbox', {
						name: 'Grafisch geheugen delen met de GPU (DMABUF)'
					})
				).toBeInTheDocument();
				expect(
					within(submenu).getByRole('menuitem', {
						name: /Werkt pas na een herstart van Streamline/
					})
				).toBeInTheDocument();
			});

			describe('with Audio host under it', () => {
				it('opens the submenu of the one the pointer is on, and closes the other', async () => {
					render(HostMenuBar, props());
					await hostsAreKnown();
					await openMenu('Settings');

					await fireEvent.pointerEnter(graphicsItem());
					await screen.findByRole('menu', { name: 'Graphics' });
					expect(screen.queryByRole('menu', { name: 'Audio host' })).not.toBeInTheDocument();

					await fireEvent.pointerEnter(audioHostItem());
					await screen.findByRole('menu', { name: 'Audio host' });
					expect(screen.queryByRole('menu', { name: 'Graphics' })).not.toBeInTheDocument();

					await fireEvent.pointerEnter(graphicsItem());
					await screen.findByRole('menu', { name: 'Graphics' });
					expect(screen.queryByRole('menu', { name: 'Audio host' })).not.toBeInTheDocument();
				});

				it('keeps the keys working when the pointer goes to the other one while the focus is in a submenu', async () => {
					render(HostMenuBar, props());
					await hostsAreKnown();
					await openGraphics();
					await waitFor(() => expect(dmabufItem()).toHaveFocus());

					await fireEvent.pointerEnter(audioHostItem());

					await screen.findByRole('menu', { name: 'Audio host' });
					expect(audioHostItem()).toHaveFocus();
					await fireEvent.keyDown(audioHostItem(), { key: 'ArrowRight' });
					await waitFor(() => expect(radio('Auto')).toHaveFocus());

					await fireEvent.pointerEnter(graphicsItem());

					await screen.findByRole('menu', { name: 'Graphics' });
					expect(graphicsItem()).toHaveFocus();
					await fireEvent.keyDown(graphicsItem(), { key: 'ArrowDown' });
					expect(audioHostItem()).toHaveFocus();
				});

				it('leaves the focus in the submenu when the pointer comes back to its own entry', async () => {
					render(HostMenuBar, props());
					await hostsAreKnown();
					await openGraphics();
					await waitFor(() => expect(dmabufItem()).toHaveFocus());

					await fireEvent.pointerEnter(graphicsItem());

					expect(screen.getByRole('menu', { name: 'Graphics' })).toBeInTheDocument();
					expect(dmabufItem()).toHaveFocus();
				});

				it('leaves the submenu of Graphics open while the pointer goes to its item', async () => {
					render(HostMenuBar, props());
					await hostsAreKnown();
					await openMenu('Settings');
					await fireEvent.pointerEnter(graphicsItem());
					await screen.findByRole('menu', { name: 'Graphics' });

					await fireEvent.pointerLeave(graphicsItem());
					await fireEvent.pointerEnter(dmabufItem());

					expect(screen.getByRole('menu', { name: 'Graphics' })).toBeInTheDocument();
					expect(screen.queryByRole('menu', { name: 'Audio host' })).not.toBeInTheDocument();
				});

				it('goes from one to the other and into both with the keys', async () => {
					render(HostMenuBar, props());
					await hostsAreKnown();
					await openMenu('Settings');
					await waitFor(() => expect(item('Install plugin…')).toHaveFocus());
					await fireEvent.keyDown(item('Install plugin…'), { key: 'ArrowDown' });
					await waitFor(() => expect(graphicsItem()).toHaveFocus());

					await fireEvent.keyDown(graphicsItem(), { key: 'ArrowDown' });
					await waitFor(() => expect(audioHostItem()).toHaveFocus());
					await fireEvent.keyDown(audioHostItem(), { key: 'ArrowRight' });
					await screen.findByRole('menu', { name: 'Audio host' });
					await waitFor(() => expect(radio('Auto')).toHaveFocus());

					await fireEvent.keyDown(radio('Auto'), { key: 'ArrowLeft' });
					await waitFor(() => expect(audioHostItem()).toHaveFocus());
					await fireEvent.keyDown(audioHostItem(), { key: 'ArrowUp' });
					await waitFor(() => expect(graphicsItem()).toHaveFocus());
					await fireEvent.keyDown(graphicsItem(), { key: 'ArrowRight' });

					await screen.findByRole('menu', { name: 'Graphics' });
					await waitFor(() => expect(dmabufItem()).toHaveFocus());
					expect(screen.queryByRole('menu', { name: 'Audio host' })).not.toBeInTheDocument();
				});

				it('stores the host that is picked in the other submenu, and closes everything', async () => {
					render(HostMenuBar, props());
					await hostsAreKnown();
					await openGraphics();
					await fireEvent.pointerEnter(audioHostItem());
					await screen.findByRole('menu', { name: 'Audio host' });

					await fireEvent.click(radio('ALSA'));

					expect(settingsSet).toHaveBeenCalledExactlyOnceWith('audio.host', 'alsa');
					expect(screen.queryByRole('menu')).not.toBeInTheDocument();
				});
			});
		});

		it('offers Auto and the three Linux hosts in the submenu, with the stored one marked', async () => {
			render(HostMenuBar, props({ audioHost: 'pulseaudio' }));
			await hostsAreKnown();

			await openAudioHost();

			expect(radioTexts()).toEqual(['Auto', 'PipeWire', 'PulseAudio', 'ALSA']);
			expect(radio('PulseAudio')).toBeChecked();
			expect(radio('Auto')).not.toBeChecked();
		});

		it('says what Auto does, as plain text under the hosts', async () => {
			render(HostMenuBar, props());
			await hostsAreKnown();

			await openAudioHost();

			expect(
				within(screen.getByRole('menu', { name: 'Audio host' })).getByRole('menuitem', {
					name: 'Auto uses PipeWire, then PulseAudio, then ALSA.'
				})
			).toHaveAttribute('aria-disabled', 'true');
		});

		it('stores the host the user picks, and closes everything', async () => {
			render(HostMenuBar, props());
			await hostsAreKnown();
			await openAudioHost();

			await fireEvent.click(radio('ALSA'));

			expect(settingsSet).toHaveBeenCalledExactlyOnceWith('audio.host', 'alsa');
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('follows the stored host when it changes', async () => {
			const { rerender } = render(HostMenuBar, props({ audioHost: 'auto' }));
			await hostsAreKnown();
			await openAudioHost();

			await rerender(props({ audioHost: 'pipewire' }));

			expect(radio('PipeWire')).toBeChecked();
			expect(radio('Auto')).not.toBeChecked();
		});

		it('marks no host when the stored one is not offered on this system', async () => {
			audioHosts.mockResolvedValue(['auto', 'pipewire']);
			render(HostMenuBar, props({ audioHost: 'alsa' }));
			await hostsAreKnown();

			await openAudioHost();

			expect(screen.getAllByRole('menuitemradio')).toHaveLength(2);
			expect(screen.queryByRole('menuitemradio', { checked: true })).not.toBeInTheDocument();
		});

		it('warns and carries on when the host does not take the new audio host', async () => {
			const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
			settingsSet.mockRejectedValue(new Error('no IPC'));
			render(HostMenuBar, props());
			await hostsAreKnown();
			await openAudioHost();

			await fireEvent.click(radio('ALSA'));

			await waitFor(() =>
				expect(warn).toHaveBeenCalledWith('cannot store the audio host', new Error('no IPC'))
			);
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('opens, with Audio host greyed out, where there is only one host to pick', async () => {
			audioHosts.mockResolvedValue(['auto']);
			render(HostMenuBar, props());
			await hostsAreKnown();

			expect(title('Settings')).toBeEnabled();
			await openMenu('Settings');

			expect(audioHostItem()).toBeDisabled();
			await fireEvent.click(audioHostItem());
			expect(screen.queryByRole('menu', { name: 'Audio host' })).not.toBeInTheDocument();
		});

		it('has Audio host greyed out until the host has said which hosts there are', async () => {
			audioHosts.mockReturnValue(new Promise(() => {}));
			render(HostMenuBar, props());

			await openMenu('Settings');

			expect(audioHostItem()).toBeDisabled();
		});

		it('has Audio host greyed out, and warns, when Rust does not answer', async () => {
			const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
			audioHosts.mockRejectedValue(new Error('no IPC'));
			render(HostMenuBar, props());

			await vi.waitFor(() => expect(warn).toHaveBeenCalled());
			await openMenu('Settings');

			expect(audioHostItem()).toBeDisabled();
		});

		it('enables Audio host as soon as the hosts are known, in a menu that is open', async () => {
			let hostsAnswer: (hosts: string[]) => void = () => {};
			audioHosts.mockReturnValue(new Promise((resolve) => (hostsAnswer = resolve)));
			render(HostMenuBar, props());
			await openMenu('Settings');
			expect(audioHostItem()).toBeDisabled();

			hostsAnswer(['auto', 'alsa']);

			await waitFor(() => expect(audioHostItem()).toBeEnabled());
		});

		it('speaks Dutch on a Dutch system', async () => {
			vi.spyOn(navigator, 'languages', 'get').mockReturnValue(['nl-NL']);
			render(HostMenuBar, props());
			await hostsAreKnown();

			await fireEvent.click(title('Instellingen'));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Audiohost' }));

			expect(
				within(screen.getByRole('menu', { name: 'Audiohost' }))
					.getAllByRole('menuitemradio')
					.map((entry) => entry.textContent?.trim())
			).toEqual(['Automatisch', 'PipeWire', 'PulseAudio', 'ALSA']);
		});
	});

	describe('the Audio buffer submenu of Settings', () => {
		const submenu = () => screen.getByRole('menu', { name: 'Audio buffer' });
		const radio = (name: string) => within(submenu()).getByRole('menuitemradio', { name });
		const texts = (name: string, role: string) =>
			within(screen.getByRole('menu', { name }))
				.getAllByRole(role)
				.map((entry) => entry.textContent?.trim());
		const openBuffer = async () => {
			await openMenu('Settings');
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Audio buffer' }));
			await screen.findByRole('menu', { name: 'Audio buffer' });
		};

		it('offers five sizes with their time, with the default and the stored one marked', async () => {
			render(HostMenuBar, props({ audioBuffer: 512 }));

			await openBuffer();

			expect(texts('Audio buffer', 'menuitemradio')).toEqual([
				'64 frames (1.3 ms)',
				'128 frames (2.7 ms)',
				'256 frames (5.3 ms), default',
				'512 frames (10.7 ms)',
				'1024 frames (21.3 ms)'
			]);
			expect(radio('512 frames (10.7 ms)')).toBeChecked();
			expect(within(submenu()).getAllByRole('menuitemradio', { checked: true })).toHaveLength(1);
			expect(
				within(submenu()).getByText(/Smaller gives less delay, larger is safer against crackling/)
			).toBeInTheDocument();
		});

		it('stores the size that the user picks, and closes everything', async () => {
			render(HostMenuBar, props());
			await openBuffer();

			await fireEvent.click(radio('64 frames (1.3 ms)'));

			expect(settingsSet).toHaveBeenCalledExactlyOnceWith('audio.bufferFrames', 64);
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('says which devices run at another size, as it was when the menu opened', async () => {
			const microphone = { ...HEADSET, id: 'host:microphone', isInput: true, bufferFrames: 64 };
			const missing = { ...HEADSET, id: 'host:gone', ...GONE };
			const headset = { ...HEADSET, bufferFrames: 480 };
			const devices = [SPEAKERS, headset, microphone, missing];
			const { rerender } = render(HostMenuBar, props({ clockDevices: devices }));
			await openBuffer();

			const line = 'Headset now runs at 480 frames (10.0 ms).';
			expect(within(submenu()).getByText(line)).toBeInTheDocument();
			expect(within(submenu()).getAllByText(/now runs at/)).toHaveLength(1);
			await rerender(props({ clockDevices: [SPEAKERS] }));
			expect(within(submenu()).getByText(line)).toBeInTheDocument();
			await fireEvent.click(title('Settings'));
			await openBuffer();
			expect(within(submenu()).queryByText(/now runs at/)).not.toBeInTheDocument();
		});

		it('warns and carries on when the host does not take the size', async () => {
			const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
			settingsSet.mockRejectedValue(new Error('no IPC'));
			render(HostMenuBar, props());
			await openBuffer();

			await fireEvent.click(radio('1024 frames (21.3 ms)'));

			await waitFor(() =>
				expect(warn).toHaveBeenCalledWith('cannot store the audio buffer', new Error('no IPC'))
			);
		});

		it('speaks Dutch on a Dutch system', async () => {
			vi.spyOn(navigator, 'languages', 'get').mockReturnValue(['nl-NL']);
			render(HostMenuBar, props({ audioBuffer: 64 }));

			await fireEvent.click(title('Instellingen'));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Audiobuffer' }));

			expect(texts('Audiobuffer', 'menuitemradio').slice(1, 3)).toEqual([
				'128 frames (2,7 ms)',
				'256 frames (5,3 ms), standaard'
			]);
			expect(screen.getByText('Speakers draait nu op 256 frames (5,3 ms).')).toBeInTheDocument();
		});
	});

	describe('the Audio clock submenu of Settings', () => {
		const clockItem = () => screen.getByRole('menuitem', { name: 'Audio clock' });
		const submenu = () => screen.getByRole('menu', { name: 'Audio clock' });
		const radio = (name: string) => within(submenu()).getByRole('menuitemradio', { name });
		const radioTexts = () =>
			within(submenu())
				.getAllByRole('menuitemradio')
				.map((entry) => entry.textContent?.trim());
		const openClock = async () => {
			await openMenu('Settings');
			await fireEvent.click(clockItem());
			await screen.findByRole('menu', { name: 'Audio clock' });
		};

		it('offers Auto, the timer and the open devices, with the stored one marked', async () => {
			render(HostMenuBar, props({ audioClock: 'timer', clockDevices: [SPEAKERS, HEADSET] }));

			await openClock();

			expect(radioTexts()).toEqual(['Auto', 'Timer', 'Speakers', 'Headset']);
			expect(radio('Timer')).toBeChecked();
			expect(within(submenu()).getAllByRole('menuitemradio', { checked: true })).toHaveLength(1);
		});

		it('says what the clock does, and what happens while it is missing', async () => {
			render(HostMenuBar, props());

			await openClock();

			expect(
				within(submenu()).getByText(
					/While the clock you picked is missing or not in use, the timer takes over/
				)
			).toBeInTheDocument();
		});

		it('says of a device that records that it is an input, and of the stored one that it is missing', async () => {
			const microphone = { ...HEADSET, id: 'host:microphone', isInput: true };
			const missing = { ...microphone, id: 'host:gone', name: 'Interface', ...GONE };
			render(
				HostMenuBar,
				props({ audioClock: 'host:gone', clockDevices: [HEADSET, microphone, missing] })
			);

			await openClock();

			expect(radioTexts()).toEqual([
				'Auto',
				'Timer',
				'Headset',
				'Headset (input)',
				'Interface (input) (missing)'
			]);
			expect(radio('Interface (input) (missing)')).toBeChecked();
		});

		it('says of the stored device that it is not in use while it is plugged in', async () => {
			const unused = { ...HEADSET, isThere: false };
			render(HostMenuBar, props({ audioClock: HEADSET.id, clockDevices: [SPEAKERS, unused] }));

			await openClock();

			expect(radioTexts()).toEqual(['Auto', 'Timer', 'Speakers', 'Headset (not in use)']);
			expect(radio('Headset (not in use)')).toBeChecked();
		});

		it.each([
			['Auto', 'auto'],
			['Timer', 'timer'],
			['Speakers', 'host:speakers']
		])('stores %s when the user picks it, and closes everything', async (name, stored) => {
			render(HostMenuBar, props({ audioClock: 'host:other' }));
			await openClock();

			await fireEvent.click(radio(name));

			expect(settingsSet).toHaveBeenCalledExactlyOnceWith('audio.clock', stored);
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('keeps its list while it is open when a device comes or goes, and has the new one after that', async () => {
			const { rerender } = render(HostMenuBar, props({ clockDevices: [SPEAKERS, HEADSET] }));
			await openClock();

			await rerender(props({ clockDevices: [HEADSET] }));
			expect(radioTexts()).toEqual(['Auto', 'Timer', 'Speakers', 'Headset']);

			await fireEvent.click(title('Settings'));
			await openClock();
			expect(radioTexts()).toEqual(['Auto', 'Timer', 'Headset']);
		});

		it('follows the stored clock while it is open', async () => {
			const { rerender } = render(HostMenuBar, props());
			await openClock();

			await rerender(props({ audioClock: 'host:speakers' }));

			expect(radio('Speakers')).toBeChecked();
			expect(radio('Auto')).not.toBeChecked();
		});

		it('warns and carries on when the host does not take the clock', async () => {
			const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
			settingsSet.mockRejectedValue(new Error('no IPC'));
			render(HostMenuBar, props());
			await openClock();

			await fireEvent.click(radio('Timer'));

			await waitFor(() =>
				expect(warn).toHaveBeenCalledWith('cannot store the audio clock', new Error('no IPC'))
			);
		});

		it('speaks Dutch on a Dutch system', async () => {
			vi.spyOn(navigator, 'languages', 'get').mockReturnValue(['nl-NL']);
			const missing = { ...HEADSET, isInput: true, ...GONE };
			const unused = { ...missing, id: 'host:unused', isPluggedIn: true };
			render(HostMenuBar, props({ clockDevices: [missing, unused] }));

			await fireEvent.click(title('Instellingen'));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Audioklok' }));

			expect(
				within(screen.getByRole('menu', { name: 'Audioklok' }))
					.getAllByRole('menuitemradio')
					.map((entry) => entry.textContent?.trim())
			).toEqual([
				'Automatisch',
				'Timer',
				'Headset (invoer) (ontbreekt)',
				'Headset (invoer) (niet in gebruik)'
			]);
		});
	});

	describe('the View menu', () => {
		const snapItem = () => screen.getByRole('menuitemcheckbox', { name: 'Snap windows' });

		it('shows Snap windows as on while the setting is on', async () => {
			render(HostMenuBar, props({ snapWindows: true }));

			await openMenu('View');

			expect(snapItem()).toBeChecked();
		});

		it('shows Snap windows as off while the setting is off', async () => {
			render(HostMenuBar, props({ snapWindows: false }));

			await openMenu('View');

			expect(snapItem()).not.toBeChecked();
		});

		it('switches the setting off in the host, and closes', async () => {
			render(HostMenuBar, props({ snapWindows: true }));
			await openMenu('View');

			await fireEvent.click(snapItem());

			expect(settingsSet).toHaveBeenCalledExactlyOnceWith('ui.snapWindows', false);
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('switches the setting on in the host', async () => {
			render(HostMenuBar, props({ snapWindows: false }));
			await openMenu('View');

			await fireEvent.click(snapItem());

			expect(settingsSet).toHaveBeenCalledExactlyOnceWith('ui.snapWindows', true);
		});

		it('follows the setting of the host', async () => {
			const { rerender } = render(HostMenuBar, props({ snapWindows: true }));
			await openMenu('View');

			await rerender(props({ snapWindows: false }));

			expect(snapItem()).not.toBeChecked();
		});

		it('warns in the console and stays as the host has it when the host does not take the change', async () => {
			const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
			settingsSet.mockRejectedValue(new Error('no IPC'));
			render(HostMenuBar, props({ snapWindows: true }));
			await openMenu('View');

			await fireEvent.click(snapItem());

			await waitFor(() =>
				expect(warn).toHaveBeenCalledWith('cannot save the snap setting', new Error('no IPC'))
			);
			await openMenu('View');
			expect(snapItem()).toBeChecked();
		});

		it('speaks Dutch on a Dutch system', async () => {
			vi.spyOn(navigator, 'languages', 'get').mockReturnValue(['nl-NL']);
			render(HostMenuBar, props());

			await fireEvent.click(title('Beeld'));

			expect(
				screen.getByRole('menuitemcheckbox', { name: 'Vensters laten vastklikken' })
			).toBeInTheDocument();
			expect(
				screen.getByRole('menuitem', { name: 'Vensters in beeld brengen' })
			).toBeInTheDocument();
		});

		describe('the Layout submenu', () => {
			const layout = (id: string, name: string, isActive = false) => ({
				id,
				name,
				isActive,
				createdAt: 0,
				updatedAt: 0
			});
			const layouts = [layout('b', 'Evening'), layout('a', 'Default', true)];
			const openLayouts = async () => {
				await openMenu('View');
				await fireEvent.click(screen.getByRole('menuitem', { name: 'Layout' }));
				return screen.findByRole('menu', { name: 'Layout' });
			};

			it('has the layouts in the order it gets them, with the open one marked', async () => {
				render(HostMenuBar, props({ layouts }));

				const submenu = await openLayouts();

				const radios = within(submenu).getAllByRole('menuitemradio');
				expect(radios.map((entry) => entry.textContent?.trim())).toEqual(['Evening', 'Default']);
				expect(within(submenu).getByRole('menuitemradio', { checked: true })).toBe(radios[1]);
			});

			it('switches to the layout that the user picks, and closes everything', async () => {
				const onswitchlayout = vi.fn();
				render(HostMenuBar, props({ layouts, onswitchlayout }));
				const submenu = await openLayouts();

				await fireEvent.click(within(submenu).getByRole('menuitemradio', { name: 'Evening' }));

				expect(onswitchlayout).toHaveBeenCalledExactlyOnceWith('b');
				expect(screen.queryByRole('menu')).not.toBeInTheDocument();
			});

			it('is there only when there is another layout to go to', async () => {
				render(HostMenuBar, props({ layouts: layouts.slice(1) }));

				await openMenu('View');

				expect(screen.queryByRole('menuitem', { name: 'Layout' })).not.toBeInTheDocument();
			});

			it('speaks Dutch on a Dutch system', async () => {
				vi.spyOn(navigator, 'languages', 'get').mockReturnValue(['nl-NL']);
				render(HostMenuBar, props({ layouts }));

				await openMenu('Beeld');

				expect(screen.getByRole('menuitem', { name: 'Indeling' })).toBeInTheDocument();
			});
		});

		describe('Bring windows into view', () => {
			it('comes last, set apart from the switches', async () => {
				render(HostMenuBar, props());

				await openMenu('View');

				const entries = screen.getByRole('menu').querySelectorAll('button');
				expect([...entries].map((entry) => entry.textContent?.trim())).toEqual([
					'Snap windows',
					'Ask before closing a window',
					'Bring windows into view'
				]);
				expect(within(screen.getByRole('menu')).getByRole('separator')).toBeInTheDocument();
			});

			it('asks for the windows to be brought into view, and closes the menu', async () => {
				const onbringwindowsintoview = vi.fn();
				render(HostMenuBar, props({ onbringwindowsintoview }));
				await openMenu('View');

				await fireEvent.click(item('Bring windows into view'));

				expect(onbringwindowsintoview).toHaveBeenCalledOnce();
				expect(screen.queryByRole('menu')).not.toBeInTheDocument();
			});

			it('changes no setting', async () => {
				render(HostMenuBar, props());
				await openMenu('View');

				await fireEvent.click(item('Bring windows into view'));

				expect(settingsSet).not.toHaveBeenCalled();
			});
		});
	});

	it('has a Dutch text for every English one of the menus', () => {
		const menuKeys = (messages: Record<string, unknown>) =>
			Object.keys(messages)
				.filter((key) =>
					/^(help|menu|settings_audio_host|settings_dmabuf_renderer|snap_windows|bring_windows_into_view)/.test(
						key
					)
				)
				.sort();

		expect(menuKeys(english).length).toBeGreaterThan(0);
		expect(menuKeys(dutch)).toEqual(menuKeys(english));
	});
});
