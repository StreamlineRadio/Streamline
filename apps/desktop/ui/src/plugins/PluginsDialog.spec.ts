import { Modal } from '@streamline/components';
import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { createRawSnippet, tick, type ComponentProps } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ListedModule_Serialize as ListedModule, StopReason } from '../lib/bindings';
import { overwriteGetLocale } from '../paraglide/runtime.js';
import { PluginList } from './plugin-list.svelte';
import PluginsDialog from './PluginsDialog.svelte';

const {
	moduleLoadAgain,
	moduleSetEnabled,
	moduleSetHidden,
	pluginFolderFiles,
	pluginFolderInstall,
	pluginFolderOpen,
	pluginInstallPick,
	pluginOwnFolderOpen
} = vi.hoisted(() => ({
	moduleLoadAgain: vi.fn(async (): Promise<null> => null),
	moduleSetEnabled: vi.fn(async (): Promise<boolean> => true),
	moduleSetHidden: vi.fn(async (): Promise<null> => null),
	pluginFolderFiles: vi.fn(async (): Promise<string[]> => []),
	pluginFolderInstall: vi.fn(async (): Promise<null> => null),
	pluginFolderOpen: vi.fn(async (): Promise<null> => null),
	pluginInstallPick: vi.fn(async (): Promise<null> => null),
	pluginOwnFolderOpen: vi.fn<(moduleId: string) => Promise<null>>(async () => null)
}));

vi.mock('../lib/bindings', () => ({
	commands: {
		moduleLoadAgain,
		moduleSetEnabled,
		moduleSetHidden,
		pluginFolderFiles,
		pluginFolderInstall,
		pluginFolderOpen,
		pluginInstallPick,
		pluginOwnFolderOpen
	}
}));
vi.mock('@fortawesome/svelte-fontawesome', () => ({ FontAwesomeIcon: vi.fn() }));

const DECK = 'streamline.deck';
const JINGLES = 'com.alice.jingles';
/** The name has Unicode isolates around it. */
const REMOVE_JINGLES = 'Remove \u2068Jingles\u2069…';

const listed = (overrides: Partial<ListedModule> = {}): ListedModule => ({
	builtIn: false,
	enabled: true,
	hidden: false,
	name: { en: 'Jingles', nl: 'Jingles en meer' },
	title: { en: 'Jingles' },
	author: 'Alice Radio',
	version: '2.1.0',
	sha256: 'ab',
	hasWindows: true,
	status: 'running',
	stop: null,
	windowSize: null,
	...overrides
});
const deck = listed({ builtIn: true, name: null, author: null, version: null, sha256: null });
const stopped = (reason: StopReason, overrides: Partial<ListedModule['stop']> = {}) =>
	listed({
		status: 'stopped',
		stop: { reason, interface: null, otherModule: null, runsOn: false, ...overrides }
	});

function renderList(
	modules: Record<string, ListedModule>,
	overrides: Partial<ComponentProps<typeof PluginsDialog>> = {}
) {
	const props = {
		list: new PluginList(),
		modules,
		appVersion: '1.2.3',
		hasWindowOf: () => true,
		hasSettings: () => false,
		onopensettings: vi.fn(),
		onremove: vi.fn(),
		onclose: vi.fn(),
		...overrides
	};
	return { ...render(PluginsDialog, props), props };
}

const section = (name: string) => screen.getByRole('region', { name });
const rowOf = (moduleId: string) => screen.getAllByText(moduleId).at(-1)!.closest('li')!;
const statusOf = (moduleId: string) => within(rowOf(moduleId)).getByRole('status');
const toggle = (name: string) => screen.getByRole('switch', { name });
const button = (name: string) => screen.getByRole('button', { name });
const closeButton = () => screen.getAllByRole('button', { name: 'Close' }).at(-1)!;

describe('PluginsDialog', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		pluginFolderFiles.mockResolvedValue([]);
		vi.spyOn(console, 'warn').mockImplementation(() => {});
	});

	afterEach(() => {
		vi.restoreAllMocks();
		overwriteGetLocale(() => 'en');
	});

	it('lists what comes with the app and what is installed, each with its name, id and version', () => {
		renderList({
			'org.bob.wall': listed({ name: { en: 'Wall' }, version: '0.4.0' }),
			[JINGLES]: listed(),
			[DECK]: deck
		});

		const builtIn = within(section('Part of Streamline')).getAllByRole('listitem');
		expect(builtIn).toHaveLength(1);
		expect(builtIn[0]).toHaveTextContent('Deck');
		expect(builtIn[0]).toHaveTextContent('streamline.deck');
		expect(builtIn[0]).toHaveTextContent('Version 1.2.3');
		const installed = within(section('Installed plugins')).getAllByRole('listitem');
		expect(installed.map((row) => within(row).getByRole('heading').textContent)).toEqual([
			'Jingles',
			'Wall'
		]);
		expect(installed[0]).toHaveTextContent('com.alice.jingles');
		expect(installed[0]).toHaveTextContent('Version 2.1.0');
	});

	it('has the maker of each plugin beside its version, and none for what comes with the app', async () => {
		const { rerender } = renderList({ [DECK]: deck, [JINGLES]: listed() });
		const maker = () => within(rowOf(JINGLES)).getByText('by \u2068Alice Radio\u2069');

		expect(maker().parentElement).toHaveTextContent('com.alice.jingles Version 2.1.0 by');
		// It is a name from outside, and is cut when it is long.
		expect(maker()).toHaveAttribute('translate', 'no');
		expect(maker()).toHaveAttribute('title', 'Alice Radio');
		expect(rowOf(DECK)).not.toHaveTextContent(/\bby\b/);
		await rerender({ modules: { [JINGLES]: listed({ author: 'Bob' }) } });
		expect(rowOf(JINGLES)).toHaveTextContent('by \u2068Bob\u2069');
	});

	it('says who made a plugin in the language of the app', () => {
		overwriteGetLocale(() => 'nl');

		renderList({ [JINGLES]: listed() });

		expect(rowOf(JINGLES)).toHaveTextContent('van \u2068Alice Radio\u2069');
	});

	it('says it when no plugin is installed', () => {
		renderList({ [DECK]: deck });

		expect(section('Installed plugins')).toHaveTextContent('You have no plugins installed.');
	});

	it('has the id for the name of a plugin that could not be read, and no version', () => {
		renderList({ [JINGLES]: { ...stopped('failed'), name: null, author: null, version: null } });

		expect(within(rowOf(JINGLES)).getByRole('heading')).toHaveTextContent(JINGLES);
		expect(rowOf(JINGLES)).not.toHaveTextContent('Version');
		expect(rowOf(JINGLES)).not.toHaveTextContent(/\bby\b/);
	});

	it('has the names in the language of the app', () => {
		overwriteGetLocale(() => 'nl');

		renderList({ [JINGLES]: listed() });

		expect(toggle('Aan: Jingles en meer')).toBeChecked();
	});

	it('can only remove what the user installed', async () => {
		const { props } = renderList({ [DECK]: deck, [JINGLES]: listed() });

		expect(screen.queryByRole('button', { name: /^Remove .*Deck/ })).not.toBeInTheDocument();
		await fireEvent.click(button(REMOVE_JINGLES));

		expect(props.onremove).toHaveBeenCalledExactlyOnceWith(JINGLES);
	});

	it('opens the folder of each installed plugin, also one that is off or could not be read', async () => {
		pluginOwnFolderOpen.mockRejectedValueOnce(new Error('no file manager'));
		renderList({
			[DECK]: deck,
			[JINGLES]: listed(),
			'org.bob.wall': listed({ name: null, enabled: false })
		});

		expect(screen.queryByRole('button', { name: /Deck.*keeps its files/ })).not.toBeInTheDocument();
		await fireEvent.click(button('Open the folder where \u2068Jingles\u2069 keeps its files'));
		await fireEvent.click(button('Open the folder where \u2068org.bob.wall\u2069 keeps its files'));

		expect(pluginOwnFolderOpen.mock.calls).toEqual([[JINGLES], ['org.bob.wall']]);
	});

	it('opens the settings of a plugin that has no window for them', async () => {
		const { props } = renderList(
			{ [DECK]: deck, [JINGLES]: listed({ hasWindows: false }) },
			{ hasSettings: (moduleId) => moduleId === JINGLES }
		);
		expect(screen.queryByRole('button', { name: /^Settings of .*Deck/ })).not.toBeInTheDocument();

		await fireEvent.click(button('Settings of \u2068Jingles\u2069'));

		expect(props.onopensettings).toHaveBeenCalledExactlyOnceWith(JINGLES);
	});

	describe('how a plugin does', () => {
		const loadAgain = () => screen.queryByRole('button', { name: 'Load again: Jingles' });

		it.each([
			['running', listed(), 'Running.'],
			['starting', listed({ status: 'starting' }), 'Starting…'],
			['hidden', listed({ hidden: true }), 'It runs on while its windows are hidden.'],
			[
				'without a window',
				listed({ hasWindows: false }),
				'It works in the background, without a window.'
			],
			[
				'turned off',
				listed({ enabled: false }),
				'Turned off. Its windows come back when you turn it on.'
			]
		])('%s', (_state, plugin, text) => {
			renderList({ [JINGLES]: plugin });

			expect(statusOf(JINGLES).textContent?.trim()).toBe(text);
			expect(loadAgain()).toHaveClass('invisible');
		});

		it('says nothing about windows when none of them comes back or shows', async () => {
			const off = listed({ enabled: false });
			const { rerender } = renderList({ [JINGLES]: off }, { hasWindowOf: () => false });
			expect(statusOf(JINGLES).textContent?.trim()).toBe('Turned off.');

			await rerender({ modules: { [JINGLES]: { ...off, hidden: true } }, hasWindowOf: () => true });
			expect(statusOf(JINGLES).textContent?.trim()).toBe('Turned off.');

			await rerender({ modules: { [JINGLES]: listed() }, hasWindowOf: () => false });
			expect(statusOf(JINGLES).textContent?.trim()).toBe('None of its windows is open.');
		});

		it.each(['crashed', 'hung', 'changed', 'failed', 'untested'] as const)(
			'stopped because it %s, with a button to load it again',
			async (reason) => {
				renderList({ [JINGLES]: stopped(reason) });
				expect(statusOf(JINGLES).textContent?.trim()).not.toBe('');

				await fireEvent.click(loadAgain()!);

				expect(moduleLoadAgain).toHaveBeenCalledExactlyOnceWith(JINGLES);
			}
		);

		it('stopped because of another, without a button that does nothing', () => {
			renderList({
				[JINGLES]: stopped('interfaceClash', {
					interface: 'com.alice.jingles@1',
					otherModule: 'org.bob.wall'
				})
			});

			expect(statusOf(JINGLES)).toHaveTextContent('org.bob.wall');
			expect(statusOf(JINGLES)).toHaveTextContent('com.alice.jingles@1');
			expect(loadAgain()).toHaveClass('invisible');
		});

		it('stopped in some of its windows only', () => {
			renderList({ [JINGLES]: stopped('crashed', { runsOn: true }) });

			expect(statusOf(JINGLES)).toHaveTextContent('In the others it runs on.');
			expect(loadAgain()).not.toHaveClass('invisible');
		});

		it('is not about why it stopped once it is turned off', () => {
			renderList({ [JINGLES]: { ...stopped('crashed'), enabled: false } });

			expect(statusOf(JINGLES)).toHaveTextContent('Turned off.');
		});

		it('gives the focus to the switch when the button to load it again goes', async () => {
			const { rerender } = renderList({ [JINGLES]: stopped('crashed') });
			loadAgain()!.focus();

			await rerender({ modules: { [JINGLES]: listed({ status: 'starting' }) } });

			expect(toggle('On: Jingles')).toHaveFocus();
		});

		it('leaves the focus there when the second press of a double-click finds no button any more', async () => {
			const { rerender } = renderList({ [JINGLES]: stopped('crashed') });
			// What the browser presses once the button is invisible.
			const place = loadAgain()!.parentElement!;
			expect(await fireEvent.mouseDown(loadAgain()!)).toBe(true);

			await rerender({ modules: { [JINGLES]: listed({ status: 'starting' }) } });

			expect(await fireEvent.mouseDown(place)).toBe(false);
			expect(await fireEvent.mouseDown(statusOf(JINGLES))).toBe(true);
		});
	});

	describe('the switches', () => {
		it('turn a module off, and say what the store has once it has that', async () => {
			const { rerender } = renderList({ [DECK]: deck });
			expect(toggle('On: Deck')).toBeChecked();

			await fireEvent.click(toggle('On: Deck'));

			expect(moduleSetEnabled).toHaveBeenCalledExactlyOnceWith(DECK, false);
			expect(toggle('On: Deck')).not.toBeChecked();
			await rerender({ modules: { [DECK]: { ...deck, enabled: false } } });
			expect(toggle('On: Deck')).not.toBeChecked();
			await rerender({ modules: { [DECK]: deck } });
			expect(toggle('On: Deck')).toBeChecked();
		});

		it('hide the windows of a module', async () => {
			renderList({ [DECK]: deck });
			expect(toggle('Show windows: Deck')).toBeChecked();

			await fireEvent.click(toggle('Show windows: Deck'));

			expect(moduleSetHidden).toHaveBeenCalledExactlyOnceWith(DECK, true);
		});

		it('do nothing twice while the app is still asking', async () => {
			let answer!: (isChanged: boolean) => void;
			moduleSetEnabled.mockReturnValueOnce(new Promise((resolve) => (answer = resolve)));
			renderList({ [DECK]: deck });
			await fireEvent.click(toggle('On: Deck'));
			expect(toggle('On: Deck')).toHaveAttribute('aria-disabled', 'true');

			await fireEvent.click(toggle('On: Deck'));
			expect(moduleSetEnabled).toHaveBeenCalledOnce();
			answer(false);

			await vi.waitFor(() => expect(toggle('On: Deck')).toBeChecked());
			expect(toggle('On: Deck')).not.toHaveAttribute('aria-disabled');
		});

		it('cannot hide the windows of a module that is off', async () => {
			renderList({ [DECK]: { ...deck, enabled: false } });

			await fireEvent.click(toggle('Show windows: Deck'));

			expect(moduleSetHidden).not.toHaveBeenCalled();
			expect(toggle('Show windows: Deck')).toBeChecked();
		});

		it('are only for a window when the module has one', () => {
			renderList({ [JINGLES]: listed({ hasWindows: false }) });

			expect(toggle('On: Jingles').closest('.invisible')).toBeNull();
			expect(toggle('Show windows: Jingles').closest('.invisible')).not.toBeNull();
		});

		it('go back and say so when it could not be saved', async () => {
			moduleSetHidden.mockImplementationOnce(async () => {
				await tick();
				throw new Error('full');
			});
			renderList({ [DECK]: deck });

			await fireEvent.click(toggle('Show windows: Deck'));

			await vi.waitFor(() =>
				expect(statusOf(DECK)).toHaveTextContent("Streamline couldn't save this")
			);
			expect(toggle('Show windows: Deck')).toBeChecked();
			await fireEvent.click(toggle('Show windows: Deck'));
			expect(statusOf(DECK)).not.toHaveTextContent("Streamline couldn't save this");
		});

		it('say that until the module does something else, or is loaded again', async () => {
			const { rerender } = renderList({ [JINGLES]: listed() });
			const failToHide = async () => {
				moduleSetHidden.mockRejectedValueOnce(new Error('full'));
				await fireEvent.click(toggle('Show windows: Jingles'));
				await vi.waitFor(() =>
					expect(statusOf(JINGLES)).toHaveTextContent("Streamline couldn't save this")
				);
			};
			await failToHide();
			await rerender({ modules: { [JINGLES]: listed(), [DECK]: deck } });
			expect(statusOf(JINGLES)).toHaveTextContent("Streamline couldn't save this");

			await rerender({ modules: { [JINGLES]: stopped('crashed') } });
			expect(statusOf(JINGLES)).toHaveTextContent('crashed');
			await failToHide();
			await rerender({ modules: { [JINGLES]: stopped('hung') } });
			expect(statusOf(JINGLES)).not.toHaveTextContent("Streamline couldn't save this");

			await failToHide();
			await fireEvent.click(button('Load again: Jingles'));
			expect(statusOf(JINGLES)).not.toHaveTextContent("Streamline couldn't save this");
		});
	});

	describe('the plugin folder', () => {
		const FILES = 'In the plugin folder, not installed';

		it('has the files in it that are not installed, last in the list', async () => {
			pluginFolderFiles.mockResolvedValueOnce(['jingles.slplugin', 'wall.slplugin']);
			renderList({ [DECK]: deck });

			const files = await screen.findByRole('region', { name: FILES });

			expect(screen.getAllByRole('region').at(-1)).toBe(files);
			expect(within(files).getAllByRole('listitem')).toHaveLength(2);
			await fireEvent.click(button('Install wall.slplugin'));
			expect(pluginFolderInstall).toHaveBeenCalledExactlyOnceWith('wall.slplugin');
		});

		it('is not in the list without such a file', async () => {
			renderList({ [DECK]: deck });
			await tick();

			expect(screen.queryByRole('region', { name: FILES })).not.toBeInTheDocument();
		});

		it('is read again when the user comes back to the app, and the focus stays in the dialog', async () => {
			pluginFolderFiles.mockResolvedValueOnce(['wall.slplugin']);
			renderList({ [DECK]: deck });
			(await screen.findByRole('button', { name: 'Install wall.slplugin' })).focus();

			await fireEvent.focus(window);

			await vi.waitFor(() =>
				expect(screen.queryByRole('region', { name: FILES })).not.toBeInTheDocument()
			);
			await vi.waitFor(() => expect(closeButton()).toHaveFocus());
		});

		it('leaves the list its height when a file goes before its plugin is there', async () => {
			pluginFolderFiles.mockResolvedValue(['jingles.slplugin']);
			const { rerender } = renderList({ [DECK]: deck });
			await screen.findByText('jingles.slplugin');
			const content = section('Part of Streamline').parentElement!;
			expect(content.style.minHeight).toBe('');

			vi.spyOn(content, 'offsetHeight', 'get').mockReturnValue(600);
			pluginFolderFiles.mockResolvedValue([]);
			await fireEvent.focus(window);
			await vi.waitFor(() => expect(screen.queryByText('jingles.slplugin')).toBeNull());
			await new Promise((resolve) => setTimeout(resolve, 100));
			expect(content.style.minHeight).toBe('600px');

			await rerender({ modules: { [DECK]: deck, [JINGLES]: listed() } });
			await vi.waitFor(() => expect(content.style.minHeight).toBe(''));
		});

		it('leaves the list its height for a moment only when a file goes without a plugin', async () => {
			pluginFolderFiles.mockResolvedValueOnce(['jingles.slplugin']);
			renderList({ [DECK]: deck });
			await screen.findByText('jingles.slplugin');
			const content = section('Part of Streamline').parentElement!;

			await fireEvent.focus(window);

			expect(content.style.minHeight).not.toBe('');
			await vi.waitFor(() => expect(content.style.minHeight).toBe(''), 3000);
			expect(screen.queryByText('jingles.slplugin')).toBeNull();
		});

		it('leaves the list where the user scrolled it while it was read', async () => {
			renderList({ [DECK]: deck });
			const content = section('Part of Streamline').parentElement!;
			const scroller = content.parentElement!;
			await vi.waitFor(() => expect(content.style.minHeight).toBe(''));
			let giveFiles: (files: string[]) => void = () => {};
			pluginFolderFiles.mockReturnValueOnce(new Promise((resolve) => (giveFiles = resolve)));
			scroller.scrollTop = 34;
			await fireEvent.focus(window);

			scroller.scrollTop = 120;
			giveFiles(['jingles.slplugin']);
			await screen.findByText('jingles.slplugin');
			await vi.waitFor(() => expect(content.style.minHeight).toBe(''), 3000);

			expect(scroller.scrollTop).toBe(120);
		});

		it('is read again when other plugins are installed, and not for any other change', async () => {
			const wall = listed({ sha256: 'cd' });
			pluginFolderFiles.mockResolvedValue(['jingles.slplugin']);
			const { rerender } = renderList({ 'org.bob.wall': wall });
			await screen.findByRole('button', { name: 'Install jingles.slplugin' });
			await rerender({ modules: { 'org.bob.wall': { ...wall, status: 'starting' } } });
			expect(pluginFolderFiles).toHaveBeenCalledOnce();

			pluginFolderFiles.mockResolvedValue([]);
			await rerender({ modules: { 'org.bob.wall': wall, [JINGLES]: listed() } });
			await vi.waitFor(() =>
				expect(screen.queryByRole('region', { name: FILES })).not.toBeInTheDocument()
			);

			pluginFolderFiles.mockResolvedValue(['jingles.slplugin']);
			await rerender({ modules: { 'org.bob.wall': wall, [JINGLES]: listed({ sha256: 'ef' }) } });
			await screen.findByRole('region', { name: FILES });
			expect(pluginFolderFiles).toHaveBeenCalledTimes(3);
		});

		it('opens in the file manager, and another file can be picked', async () => {
			renderList({ [DECK]: deck });

			await fireEvent.click(button('Open plugin folder'));
			await fireEvent.click(button('Install plugin…'));

			expect(pluginFolderOpen).toHaveBeenCalledOnce();
			expect(pluginInstallPick).toHaveBeenCalledOnce();
		});
	});

	describe('the focus and the keys', () => {
		/** Another dialog, which comes over the list. */
		const cover = () =>
			render(Modal, {
				title: 'Over',
				onClose: vi.fn(),
				children: createRawSnippet(() => ({ render: () => '<button>Yes</button>' }))
			});

		it('start on Close', () => {
			renderList({ [DECK]: deck, [JINGLES]: listed() });

			expect(closeButton()).toHaveFocus();
		});

		it.each([
			['the button that removes', () => button(REMOVE_JINGLES)],
			['a switch', () => toggle('On: Jingles')]
		])('are back on %s after a dialog that came from it', async (_, control) => {
			renderList({ [DECK]: deck, [JINGLES]: listed() });
			await fireEvent.click(control());

			const over = cover();
			expect(control().closest('[role="dialog"]')).toHaveAttribute('inert');
			over.unmount();

			expect(control()).toHaveFocus();
		});

		it('are on Close when what the dialog came from is gone by the time it closes', async () => {
			const { rerender } = renderList({ [DECK]: deck, [JINGLES]: listed() });
			await fireEvent.click(button(REMOVE_JINGLES));
			const over = cover();

			await rerender({ modules: { [DECK]: deck } });
			over.unmount();

			await vi.waitFor(() => expect(closeButton()).toHaveFocus());
		});

		it('are not for the second click of a double-click that began before it', async () => {
			const { props } = renderList({ [JINGLES]: listed() });

			await fireEvent.click(button(REMOVE_JINGLES), { detail: 2 });
			await fireEvent.click(toggle('On: Jingles'), { detail: 2 });
			expect(props.onremove).not.toHaveBeenCalled();
			expect(moduleSetEnabled).not.toHaveBeenCalled();

			await fireEvent.mouseDown(toggle('On: Jingles'), { detail: 1 });
			await fireEvent.click(toggle('On: Jingles'), { detail: 2 });
			expect(moduleSetEnabled).toHaveBeenCalledExactlyOnceWith(JINGLES, false);
		});
	});
});
