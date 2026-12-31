import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick, type ComponentProps } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { overwriteGetLocale } from '../paraglide/runtime.js';
import { PluginRemoval } from './plugin-removal.svelte';
import RemovePlugin from './RemovePlugin.svelte';

const { pluginNeededBy, pluginRemove } = vi.hoisted(() => ({
	pluginNeededBy: vi.fn(async (): Promise<Record<string, string>[]> => []),
	pluginRemove: vi.fn(async (): Promise<null> => null)
}));

vi.mock('../lib/bindings', () => ({ commands: { pluginNeededBy, pluginRemove } }));
vi.mock('@fortawesome/svelte-fontawesome', () => ({ FontAwesomeIcon: vi.fn() }));

const status = () => screen.getByRole('status');
const button = (name: string) => screen.getAllByRole('button', { name }).at(-1)!;
const keep = () => screen.getByRole('checkbox', { name: /^Keep its settings/ });

function renderQuestion(overrides: Partial<ComponentProps<typeof RemovePlugin>> = {}) {
	const onremoved = vi.fn();
	const onclose = vi.fn();
	const removal = new PluginRemoval('com.alice.jingles', 'Jingles', onremoved);
	const use = 'inWindows' as const;
	render(RemovePlugin, { removal, use, onAir: false, onclose, ...overrides });
	return { onremoved, onclose };
}

describe('RemovePlugin', () => {
	beforeEach(() => {
		pluginRemove.mockReset().mockResolvedValue(null);
		pluginNeededBy.mockReset().mockResolvedValue([]);
		vi.spyOn(console, 'warn').mockImplementation(() => {});
	});

	afterEach(() => {
		vi.restoreAllMocks();
		overwriteGetLocale(() => 'en');
	});

	it('says which plugin it is and what happens to its windows, with the focus on Cancel', () => {
		renderQuestion();

		const facts = screen.getByRole('region', { name: 'The plugin' });
		expect(facts).toHaveTextContent('Jingles');
		expect(facts).toHaveTextContent('com.alice.jingles');
		expect(status()).toHaveTextContent('Its windows stay where they are, with nothing in them.');
		expect(status()).not.toHaveTextContent('You are on air.');
		expect(button('Cancel')).toHaveFocus();
		expect(keep()).toBeChecked();
	});

	it.each([
		['inBackground', 'It works in the background now, and stops at once.'],
		['none', 'Do you want to remove this plugin?']
	] as const)('says what stops when it is used like "%s"', (use, text) => {
		renderQuestion({ use });

		expect(status()).toHaveTextContent(text);
		expect(status()).not.toHaveTextContent('windows');
	});

	it('warns on air, and about the plugins that need it', async () => {
		pluginNeededBy.mockResolvedValue([{ en: 'Wall' }, { en: 'Clock', nl: 'Klok' }]);
		renderQuestion({ onAir: true });

		await vi.waitFor(() =>
			expect(status()).toHaveTextContent(
				'These plugins need it, and stop too: \u2068Wall\u2069, \u2068Clock\u2069'
			)
		);
		expect(status()).toHaveTextContent('You are on air. The stream and the decks go on');
	});

	it.each([true, false])('removes it, and keeps what it stored: %s', async (keepsData) => {
		const { onremoved } = renderQuestion();
		if (!keepsData) await fireEvent.click(keep());

		await fireEvent.click(button('Remove'), { detail: 1 });

		expect(pluginRemove).toHaveBeenCalledExactlyOnceWith('com.alice.jingles', keepsData);
		await vi.waitFor(() => expect(onremoved).toHaveBeenCalledExactlyOnceWith(keepsData));
	});

	it('removes nothing on what is left of a press on the menu, and closes on Cancel', async () => {
		const { onclose } = renderQuestion();

		await fireEvent.click(button('Remove'), { detail: 2 });
		await fireEvent.click(button('Cancel'), { detail: 2 });
		const isHeard = await fireEvent.keyDown(button('Cancel'), { key: 'Enter', repeat: true });

		expect(isHeard).toBe(false);
		expect(pluginRemove).not.toHaveBeenCalled();
		expect(onclose).not.toHaveBeenCalled();
		await fireEvent.click(button('Cancel'), { detail: 1 });
		expect(onclose).toHaveBeenCalledOnce();
	});

	it('removes it once, stays until that is done, and can try it again when it fails', async () => {
		let fail = () => {};
		pluginRemove.mockReturnValueOnce(new Promise((_, reject) => (fail = () => reject('full'))));
		const { onremoved, onclose } = renderQuestion();

		await fireEvent.click(button('Remove'), { detail: 1 });
		await fireEvent.click(button('Remove'), { detail: 1 });
		expect(status()).toHaveTextContent('Removing…');
		expect(pluginRemove).toHaveBeenCalledOnce();
		await fireEvent.click(button('Cancel'), { detail: 1 });
		await fireEvent.keyDown(button('Cancel'), { key: 'Escape' });
		expect(onclose).not.toHaveBeenCalled();
		expect(button('Cancel')).toHaveFocus();

		fail();
		await vi.waitFor(() => expect(status()).toHaveTextContent('so nothing has changed'));
		expect(onremoved).not.toHaveBeenCalled();
		await fireEvent.click(button('Remove'), { detail: 1 });
		await tick();
		expect(onremoved).toHaveBeenCalledOnce();
	});

	it('is in the language of the app', () => {
		overwriteGetLocale(() => 'nl');
		renderQuestion({ onAir: true });

		expect(screen.getByRole('dialog', { name: 'Een plugin verwijderen' })).toBeInTheDocument();
		expect(status()).toHaveTextContent('Er wordt uitgezonden.');
	});
});
