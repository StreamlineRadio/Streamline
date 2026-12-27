import { fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { InstallRefusal, OpenInstall_Serialize as OpenInstall } from '../lib/bindings';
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
const asking: OpenInstall = { id: 5, file: 'jingles.slplugin', plugin, step: { kind: 'asking' } };
const runs: OpenInstall['step'] = { kind: 'installed', isStarting: false, stopReason: null };
const refusedFor = (reason: InstallRefusal): OpenInstall['step'] => ({
	kind: 'refused',
	reason,
	detail: null,
	installedVersion: null
});

/** The X in the corner has the name of the last button, which it does the same as. */
const button = (name: string) => screen.queryAllByRole('button', { name }).at(-1);
const status = () => screen.getByRole('status');

function renderWindow(install: OpenInstall, showsWindows = true) {
	const onopenwindow = vi.fn(async () => {});
	const { rerender } = render(InstallPlugin, { install, showsWindows, onopenwindow });
	return {
		onopenwindow,
		becomes: (step: OpenInstall['step']) => rerender({ install: { ...install, step } })
	};
}

describe('InstallPlugin', () => {
	beforeEach(() => {
		pluginInstallClose.mockClear();
		pluginInstallConfirm.mockClear();
	});

	afterEach(() => {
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
		expect(status()).toHaveTextContent('see where the files are on this computer');
		expect(status()).toHaveTextContent('change or delete those files');
		expect(button('Cancel')).toHaveFocus();
		expect(pluginInstallConfirm).not.toHaveBeenCalled();

		await fireEvent.click(button('Install')!);

		expect(pluginInstallConfirm).toHaveBeenCalledExactlyOnceWith(5);
		expect(pluginInstallClose).not.toHaveBeenCalled();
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

	it.each<[InstallRefusal, string]>([
		['unreadable', "Streamline can't read this file."],
		['notAPlugin', "This isn't a plugin for Streamline"],
		['tooLarge', 'This plugin is too large.'],
		['forbiddenFile', "something in this file that isn't allowed"],
		['otherStreamline', 'made for another version of Streamline'],
		['mistake', 'There is a mistake in this plugin'],
		['reservedId', "says that it is a part of Streamline, and it isn't"],
		['notSaved', "Streamline couldn't save the plugin"]
	])('says why it installs nothing: %s', (reason, message) => {
		renderWindow({ ...asking, step: refusedFor(reason) });

		expect(status()).toHaveTextContent(message);
		expect(button('Install')).toHaveClass('invisible');
		expect(button('Close')).toBeInTheDocument();
	});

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

	it('names the version that stays, in the language of the app', () => {
		overwriteGetLocale(() => 'nl');
		const step = { ...refusedFor('otherVersion'), installedVersion: '1.0.0' };
		renderWindow({ ...asking, step } as OpenInstall);

		expect(status()).toHaveTextContent('Je hebt al versie 1.0.0 van deze plugin.');
		expect(screen.getByText('Deuntjes')).toBeInTheDocument();
	});
});
