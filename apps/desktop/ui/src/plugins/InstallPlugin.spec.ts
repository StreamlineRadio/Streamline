import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type {
	InstallRefusal,
	OldFolderProblem,
	OpenInstall_Serialize as OpenInstall,
	StopReason,
	VersionChange
} from '../lib/bindings';
import { overwriteGetLocale } from '../paraglide/runtime.js';
import InstallPlugin from './InstallPlugin.svelte';

const { pluginInstallClose, pluginInstallConfirm } = vi.hoisted(() => ({
	pluginInstallClose: vi.fn(async () => null),
	pluginInstallConfirm: vi.fn(async () => null)
}));

vi.mock('../lib/bindings', () => ({ commands: { pluginInstallClose, pluginInstallConfirm } }));
vi.mock('@fortawesome/svelte-fontawesome', () => ({ FontAwesomeIcon: vi.fn() }));

const plugin = {
	moduleId: 'com.alice.jingles',
	name: { en: 'Jingles', nl: 'Deuntjes' },
	version: '1.2.0',
	author: 'Alice',
	homepage: 'https://example.com/',
	windowSize: { width: 400, height: 300 }
};
const asking: OpenInstall = {
	id: 5,
	file: 'jingles.slplugin',
	plugin,
	update: null,
	step: { kind: 'asking' }
};
const updating = (change: VersionChange, affected: Record<string, string>[] = []) => ({
	...asking,
	update: { installedVersion: '1.0.0', installedAuthor: null, change, affected }
});
const fromAnotherMaker = (change: VersionChange, author: string, installedAuthor: string) => ({
	...asking,
	plugin: { ...plugin, author },
	update: { ...updating(change).update, installedAuthor }
});
const runs: OpenInstall['step'] = { kind: 'installed', isStarting: false, stopReason: null };
const refusedFor = (reason: InstallRefusal): OpenInstall['step'] => ({
	kind: 'refused',
	reason,
	detail: null,
	stopReason: null,
	installedVersion: null,
	oldFolder: null
});

/** The X in the corner has the name of the last button, which it does the same as. */
const button = (name: string) => screen.queryAllByRole('button', { name }).at(-1);
const status = () => screen.getByRole('status');

/** The user has had the time to see the question. */
const lookAtIt = () => vi.advanceTimersByTime(600);

function renderWindow(install: OpenInstall, showsWindows = true, onAir = false, isOff = false) {
	const onopenwindow = vi.fn(async () => {});
	const { rerender } = render(InstallPlugin, { install, onAir, isOff, showsWindows, onopenwindow });
	return {
		onopenwindow,
		becomes: (step: OpenInstall['step']) => rerender({ install: { ...install, step } })
	};
}

describe('InstallPlugin', () => {
	beforeEach(() => {
		pluginInstallClose.mockClear();
		pluginInstallConfirm.mockClear();
		vi.useFakeTimers({ toFake: ['performance'] });
	});

	afterEach(() => {
		vi.useRealTimers();
		overwriteGetLocale(() => 'en');
	});

	it('says what the file says about the plugin, apart from what Streamline says', () => {
		renderWindow(asking);

		const facts = screen.getByRole('region', { name: 'What the file says about the plugin' });
		for (const text of [
			'Jingles',
			'1.2.0',
			'Alice',
			'https://example.com/',
			'com.alice.jingles',
			'jingles.slplugin'
		]) {
			expect(facts).toHaveTextContent(text);
			expect(status()).not.toHaveTextContent(text);
		}
		expect(screen.queryByRole('link')).not.toBeInTheDocument();
	});

	it('says what the risk is before it asks, with the focus on Cancel', async () => {
		renderWindow(asking);

		expect(status()).toHaveTextContent('Installing a plugin is at your own risk.');
		expect(status()).toHaveTextContent(
			'It can read and change your Library, see where the files are on this computer, and delete those files. It can also control the decks, even when you are on air.'
		);
		expect(button('Cancel')).toHaveFocus();
		expect(pluginInstallConfirm).not.toHaveBeenCalled();

		lookAtIt();
		await fireEvent.click(button('Install')!, { detail: 1 });

		expect(pluginInstallConfirm).toHaveBeenCalledExactlyOnceWith(5);
		expect(pluginInstallClose).not.toHaveBeenCalled();
	});

	it('installs nothing on a press that comes before the user can have seen the question', async () => {
		const { becomes } = renderWindow({ ...asking, step: { kind: 'checking' } });
		lookAtIt();
		await becomes({ kind: 'asking' });

		await fireEvent.click(button('Install')!, { detail: 1 });
		vi.advanceTimersByTime(400);
		await fireEvent.click(button('Install')!, { detail: 1 });
		expect(pluginInstallConfirm).not.toHaveBeenCalled();
		expect(button('Install')).toHaveAttribute('aria-disabled', 'false');

		vi.advanceTimersByTime(200);
		await fireEvent.click(button('Install')!, { detail: 1 });
		expect(pluginInstallConfirm).toHaveBeenCalledExactlyOnceWith(5);
	});

	it('takes the second click of a double-click for one on the window before it', async () => {
		renderWindow(asking);
		lookAtIt();

		await fireEvent.click(button('Install')!, { detail: 2 });
		await fireEvent.click(button('Cancel')!, { detail: 2 });

		expect(pluginInstallConfirm).not.toHaveBeenCalled();
		expect(pluginInstallClose).not.toHaveBeenCalled();
	});

	it('puts the focus on Cancel when the question appears, also when Install had it before', async () => {
		const { becomes } = renderWindow({ ...asking, step: { kind: 'checking' } });
		button('Install')!.focus();

		await becomes({ kind: 'asking' });

		expect(button('Cancel')).toHaveFocus();
	});

	it('gives Install no focus for a press that does nothing', async () => {
		renderWindow(asking);
		// The browser moves the focus unless the press is prevented.
		const takesFocus = (detail: number) => fireEvent.mouseDown(button('Install')!, { detail });

		expect(await takesFocus(1)).toBe(false);
		lookAtIt();
		expect(await takesFocus(2)).toBe(false);
		expect(await takesFocus(1)).toBe(true);
	});

	it.each(['Install', 'Cancel'])('does nothing for a key that is held down on %s', (name) => {
		renderWindow(asking);
		lookAtIt();

		// The browser makes a click of every one that is not prevented.
		const isNotPrevented = (repeat: boolean) => {
			const event = new KeyboardEvent('keydown', {
				key: 'Enter',
				repeat,
				cancelable: true,
				bubbles: true
			});
			return button(name)!.dispatchEvent(event);
		};

		expect(isNotPrevented(true)).toBe(false);
		expect(isNotPrevented(false)).toBe(true);
	});

	it.each(['Cancel', 'Close'])('installs nothing after %s', async (name) => {
		renderWindow(asking);

		await fireEvent.click(button(name)!);

		expect(pluginInstallClose).toHaveBeenCalledExactlyOnceWith(5);
		expect(pluginInstallConfirm).not.toHaveBeenCalled();
	});

	it.each<OpenInstall['step']>([{ kind: 'checking' }, { kind: 'installing' }])(
		'has nothing to agree to while it is $kind',
		async (step) => {
			renderWindow({ ...asking, plugin: null, step });

			expect(button('Install')).toHaveAttribute('aria-disabled', 'true');
			await fireEvent.click(button('Install')!);

			expect(pluginInstallConfirm).not.toHaveBeenCalled();
		}
	);

	it('opens the window of the plugin once it is installed, and is gone then', async () => {
		const { becomes, onopenwindow } = renderWindow(asking);
		button('Install')!.focus();
		await becomes({ kind: 'installing' });
		expect(button('Install')).toHaveFocus();
		await becomes({ kind: 'installed', isStarting: true, stopReason: null });
		expect(status()).toHaveTextContent('It is starting…');
		await becomes(runs);

		expect(status()).toHaveTextContent('The plugin is installed.');
		await fireEvent.click(button('Open its window')!);

		expect(onopenwindow).toHaveBeenCalledExactlyOnceWith('com.alice.jingles', {
			width: 400,
			height: 300
		});
		expect(pluginInstallClose).toHaveBeenCalledExactlyOnceWith(5);
	});

	it('stays when the window of the plugin does not open', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		const { onopenwindow } = renderWindow({ ...asking, step: runs });
		onopenwindow.mockRejectedValue(new Error('no layout'));

		await fireEvent.click(button('Open its window')!);

		expect(await screen.findByText("The window didn't open. Try it again.")).toBeInTheDocument();
		expect(pluginInstallClose).not.toHaveBeenCalled();
		warn.mockRestore();
	});

	it('says where a plugin without a window is, and moves the focus from the button that goes', async () => {
		const { becomes } = renderWindow({ ...asking, plugin: { ...plugin, windowSize: null } });
		button('Install')!.focus();

		await becomes(runs);

		expect(status()).toHaveTextContent('works in the background');
		expect(button('Close')).toHaveFocus();
	});

	it('says why an installed plugin does not run', () => {
		renderWindow({
			...asking,
			step: { kind: 'installed', isStarting: false, stopReason: 'crashed' }
		});

		expect(status()).toHaveTextContent('The plugin is installed.');
		expect(status()).toHaveTextContent('This module crashed and has stopped.');
	});

	it.each<StopReason>([
		'crashed',
		'hung',
		'changed',
		'failed',
		'untested',
		'interfaceMissing',
		'interfaceClash',
		'appTooOld'
	])('does not say that nothing is installed about a plugin that is: %s', (stopReason) => {
		renderWindow({ ...asking, step: { kind: 'installed', isStarting: false, stopReason } });

		expect(status()).toHaveTextContent('The plugin is installed.');
		expect(status()).not.toHaveTextContent('Nothing is installed');
	});

	it.each([
		['en', "It doesn't run, because it needs a newer version of Streamline."],
		['nl', 'De plugin draait niet, omdat er een nieuwere versie van Streamline voor nodig is.']
	] as const)('says that a plugin needs a newer Streamline, in %s', (language, message) => {
		overwriteGetLocale(() => language);
		renderWindow({
			...asking,
			step: { kind: 'installed', isStarting: false, stopReason: 'appTooOld' }
		});

		expect(status()).toHaveTextContent(message);
	});

	it.each<[InstallRefusal, string]>([
		['unreadable', "Streamline can't read this file."],
		['notAPlugin', "This isn't a plugin for Streamline"],
		['tooLarge', 'This plugin is too large.'],
		['forbiddenFile', "something in this file that isn't allowed"],
		['otherStreamline', 'made for another version of Streamline'],
		['mistake', 'There is a mistake in this plugin'],
		['reservedId', "says that it is a part of Streamline, and it isn't"],
		[
			'notSaved',
			"Streamline couldn't save the plugin, so it isn't installed. The disk may be full."
		]
	])('says why it installs nothing: %s', (reason, message) => {
		renderWindow({ ...asking, step: refusedFor(reason) });

		expect(status()).toHaveTextContent(message);
		expect(button('Install')).toHaveClass('invisible');
		expect(button('Close')).toBeInTheDocument();
	});

	it.each<['en' | 'nl', OldFolderProblem, string, string]>([
		[
			'en',
			'inUse',
			"The plugin isn't installed, because its old folder is still there:",
			'A program is using this folder, or has a file in it open. Close that program, or delete the folder yourself. Then install the plugin again.'
		],
		[
			'en',
			'noRights',
			"The plugin isn't installed, because its old folder is still there:",
			"Streamline isn't allowed to delete this folder, or something in it. Delete the folder yourself. Then install the plugin again."
		],
		[
			'en',
			'other',
			"The plugin isn't installed, because its old folder is still there:",
			"Streamline couldn't delete this folder: \u2068Input/output error (os error 5)\u2069. Delete the folder yourself. Then install the plugin again."
		],
		[
			'nl',
			'inUse',
			'De plugin is niet geïnstalleerd, want de oude map ervan staat er nog:',
			'Een programma gebruikt deze map, of heeft een bestand open dat erin staat. Sluit dat programma, of verwijder de map zelf. Installeer de plugin daarna opnieuw.'
		],
		[
			'nl',
			'noRights',
			'De plugin is niet geïnstalleerd, want de oude map ervan staat er nog:',
			'Streamline mag deze map niet verwijderen, of iets wat erin staat. Verwijder de map zelf. Installeer de plugin daarna opnieuw.'
		],
		[
			'nl',
			'other',
			'De plugin is niet geïnstalleerd, want de oude map ervan staat er nog:',
			'Streamline kon deze map niet verwijderen: \u2068Input/output error (os error 5)\u2069. Verwijder de map zelf. Installeer de plugin daarna opnieuw.'
		]
	])(
		'says which folder is in the way, why, and what to do: %s, %s',
		(locale, problem, message, whatToDo) => {
			overwriteGetLocale(() => locale);
			const path = '/home/alice/.local/share/streamline/plugin-data/com.alice.jingles';
			const oldFolder = { path, problem, reason: 'Input/output error (os error 5)' };
			renderWindow({ ...asking, step: { ...refusedFor('oldFolder'), oldFolder } } as OpenInstall);

			expect(status()).toHaveTextContent(`${message} ${path} ${whatToDo}`);
			expect(screen.getByText(path)).toHaveClass('wrap-anywhere');
			expect(status()).not.toHaveTextContent(/disk|schijf|Details/);
			expect(button(locale === 'en' ? 'Close' : 'Sluiten')).toBeInTheDocument();
		}
	);

	it('gives the maker the exact words, for whom they are', () => {
		const step = { ...refusedFor('mistake'), detail: 'the manifest has no version' };
		renderWindow({ ...asking, plugin: null, step } as OpenInstall);

		expect(screen.getByText('the manifest has no version')).toHaveAttribute('lang', 'en');
	});

	it('offers the window of a plugin that is already installed, unless the plugin is off', () => {
		renderWindow({ ...asking, step: refusedFor('alreadyInstalled') });
		expect(status()).toHaveTextContent('This plugin is already installed.');
		expect(button('Open its window')).not.toHaveClass('invisible');
	});

	it('offers no window of a plugin that is off', () => {
		renderWindow({ ...asking, step: refusedFor('alreadyInstalled') }, false);
		expect(button('Open its window')).toHaveClass('invisible');
	});

	it.each([
		['newer', 'Update a plugin', 'update it to version 1.2.0?', 'Update'],
		['older', 'Downgrade a plugin', 'downgrade it to version 1.2.0?', 'Downgrade'],
		['same', 'Update a plugin', 'another file with the same version', 'Replace']
	] as const)('asks first about a version that is %s', async (change, title, question, label) => {
		renderWindow(updating(change));

		expect(screen.getByRole('dialog', { name: title })).toBeInTheDocument();
		expect(status()).toHaveTextContent('You have version 1.0.0 of this plugin');
		expect(status()).toHaveTextContent(question);
		expect(status()).toHaveTextContent('Installing a plugin is at your own risk.');
		expect(status()).not.toHaveTextContent('You are on air.');
		expect(button('Cancel')).toHaveFocus();
		expect(screen.getAllByRole('button', { name: label }).at(-1)).toBeInTheDocument();
	});

	it.each<VersionChange>(['newer', 'older', 'same'])(
		'says that a version that is %s is from another maker, with the focus on Cancel',
		(change) => {
			renderWindow(fromAnotherMaker(change, 'Bob', 'Alice'));

			expect(status()).toHaveTextContent(
				'This version is from another maker: \u2068Bob\u2069. Yours is from \u2068Alice\u2069.'
			);
			expect(button('Cancel')).toHaveFocus();
		}
	);

	it('says nothing about the maker of a version from the same one', () => {
		renderWindow(updating('newer'));

		expect(status()).not.toHaveTextContent('maker:');
	});

	it('says in Dutch that a version is from another maker', () => {
		overwriteGetLocale(() => 'nl');
		renderWindow(fromAnotherMaker('newer', 'Bob', 'Alice'));

		expect(status()).toHaveTextContent(
			'Deze versie is van een andere maker: \u2068Bob\u2069. Die van jou is van \u2068Alice\u2069.'
		);
	});

	it('shows both makers whole, also when their names differ only at the end', () => {
		const installed = 'Foundation for Community Radio in Example North';
		const offered = 'Foundation for Community Radio in Example South';
		renderWindow(fromAnotherMaker('newer', ` ${offered} `, installed));

		expect(status()).toHaveTextContent(
			`This version is from another maker: \u2068${offered}\u2069. Yours is from \u2068${installed}\u2069.`
		);
	});

	it('warns on air that the plugin stops for a moment, and names the plugins that use it', () => {
		renderWindow(updating('older', [{ en: 'Wall' }]), true, true);

		expect(status()).toHaveTextContent('You are on air. The stream and the decks go on');
		expect(status()).toHaveTextContent('may stop working: \u2068Wall\u2069');
		expect(status()).toHaveTextContent('may break on settings that version 1.0.0 saved');
	});

	it('has a red button for an older version only, until that is installed', () => {
		const buttonOf = (install: OpenInstall, label: string) => {
			renderWindow(install);
			return screen.getAllByRole('button', { name: label }).at(-1);
		};
		expect(buttonOf(updating('newer'), 'Update')).not.toHaveClass('bg-danger-500');
		cleanup();
		expect(buttonOf(updating('older'), 'Downgrade')).toHaveClass('bg-danger-500');
		cleanup();
		const step = { kind: 'installed', isStarting: false, stopReason: null } as const;
		expect(buttonOf({ ...updating('older'), step }, 'Open its window')).not.toHaveClass(
			'bg-danger-500'
		);
	});

	it('says nothing about windows for a plugin without one', () => {
		renderWindow({ ...updating('newer'), plugin: { ...plugin, windowSize: null } });

		expect(status()).toHaveTextContent('The plugin starts again, with the settings it has now.');
		expect(status()).not.toHaveTextContent('Its windows');
	});

	it('says which version the user has after an update', async () => {
		const { becomes } = renderWindow({ ...updating('newer'), step: { kind: 'installing' } });
		expect(status()).toHaveTextContent('Installing version 1.2.0.');

		await becomes(runs);

		expect(status()).toHaveTextContent('You have version 1.2.0 now.');
		expect(button('Open its window')).toHaveAttribute('aria-disabled', 'false');
	});

	it.each([plugin.windowSize, null])(
		'says that a plugin is still off after an update, with a window of %o',
		(windowSize) => {
			const install = { ...updating('newer'), plugin: { ...plugin, windowSize }, step: runs };
			renderWindow(install, false, false, true);

			expect(status()).toHaveTextContent(
				/^You have version 1\.2\.0 now\. The plugin is still turned off\.$/
			);
			expect(button('Open its window')).toHaveClass('invisible');
		}
	);

	it('says that a plugin is still hidden after an update, and names no button', () => {
		renderWindow({ ...updating('newer'), step: runs }, false);

		expect(status()).toHaveTextContent(
			/^You have version 1\.2\.0 now\. It works in a window of its own, which is still hidden\.$/
		);
	});

	it.each<[StopReason, string]>([
		['crashed', 'It crashed when it started.'],
		['hung', 'It took too long to start.'],
		['flooded', 'It asked for more than Streamline can handle when it started.'],
		[
			'suspected',
			"One of your plugins made Streamline hang or used too much memory. It isn't clear which one, so this version was stopped too."
		],
		['failed', "It can't be loaded."],
		['untested', 'It was never tested with this version of Streamline.'],
		['interfaceMissing', "It needs another plugin that isn't installed or doesn't run."],
		['interfaceClash', "It can't work together with another plugin that you have."],
		['appTooOld', 'It needs a newer version of Streamline.']
	])('says why an update is not done, and which version stays: %s', (stopReason, text) => {
		const step = { ...refusedFor('doesNotRun'), stopReason, installedVersion: '1.0.0' };
		renderWindow({ ...updating('newer'), step } as OpenInstall);

		expect(status()).toHaveTextContent(
			`Version 1.2.0 doesn't run here, so you keep version 1.0.0. ${text}`
		);
		expect(status()).not.toHaveTextContent('starts by itself');
		expect(button('Open its window')).toBeUndefined();
	});

	it('says that the version stays when an update is not saved', () => {
		renderWindow({ ...updating('newer'), step: refusedFor('notSaved') });

		expect(status()).toHaveTextContent('so you keep version 1.0.0.');
		expect(status()).not.toHaveTextContent("isn't installed");
	});

	it('names the version that stays, in the language of the app', () => {
		overwriteGetLocale(() => 'nl');
		const step = { ...refusedFor('breaksInterface'), installedVersion: '1.0.0' };
		renderWindow({ ...asking, step } as OpenInstall);

		expect(screen.getByRole('dialog', { name: 'Een plugin bijwerken' })).toBeInTheDocument();
		expect(status()).toHaveTextContent('Je houdt versie 1.0.0.');
		expect(screen.getByText('Deuntjes')).toBeInTheDocument();
	});
});
