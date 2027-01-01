import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { overwriteGetLocale } from '../paraglide/runtime.js';
import WindowSettings from './WindowSettings.svelte';
import type { PageSettings, SettingChanges, ShownSetting } from './window-settings';

const settings = [
	{
		key: 'askBeforeRemoving',
		label: 'Ask before removing',
		value: true,
		own: false,
		fallback: true
	},
	{ key: 'showTips', label: 'Show tips', value: false, own: false, fallback: false }
] satisfies ShownSetting[];
const sharedSetting: ShownSetting = {
	shared: 'app',
	key: 'ui.snapWindows',
	label: 'Snap windows',
	value: true,
	own: false,
	fallback: true
};
const withOwn = (...keys: string[]) =>
	settings.map((setting) => ({ ...setting, own: keys.includes(setting.key) }));

const onsave = vi.fn<(changes: SettingChanges) => Promise<void>>();
const onmakedefault = vi.fn<(everyWindow: boolean) => Promise<number>>();
const onclose = vi.fn();

function open(overrides: Partial<Parameters<typeof WindowSettings>[1]> = {}) {
	return render(WindowSettings, {
		windowTitle: 'Library: A',
		settings,
		onsave,
		onmakedefault,
		onclose,
		...overrides
	});
}

const switchOf = (label: string | RegExp) => screen.getByRole('switch', { name: label });
const rowOf = (label: string | RegExp) => {
	const row = switchOf(label).closest('li');
	if (!row) throw new Error(`no row for ${label}`);
	return row;
};
const marksIn = (row: HTMLElement) =>
	within(row).queryAllByRole('img', { name: 'This window has its own value' });
const resetIn = (row: HTMLElement) =>
	within(row).queryByRole('button', { name: /^Reset to default/ });
const button = (name: string) => screen.getByRole('button', { name });
/** In the actions of the dialog. Each field has an alert of its own. */
const saveFailure = () =>
	screen.getAllByRole('alert').find((alert) => alert.closest('[data-slot="message"]'))!;
const saveFailureText = () => (saveFailure().textContent ?? '').trim();
const usedFor = () => screen.getByRole('status').textContent?.trim();
const FAILED = "Couldn't save the settings. Try again.";
const settled = () => new Promise((resolve) => setTimeout(resolve, 0));

const save = async () => {
	await fireEvent.click(screen.getByRole('button', { name: /^(Save|Opslaan)$/ }));
	await settled();
};
const FOR_NEW = 'For new windows';
const FOR_ALL = 'For new and all open windows';
/** With the pointer, so the button loses the focus to the menu, and the menu to what comes next. */
const useAsDefault = async (choice: string) => {
	await fireEvent.click(button('Use as default'));
	await fireEvent.click(screen.getByRole('menuitem', { name: choice }));
	await settled();
};
const noIpc = () => {
	vi.spyOn(console, 'warn').mockImplementation(() => {});
	return new Error('no IPC');
};

beforeEach(() => {
	onsave.mockReset();
	onsave.mockResolvedValue(undefined);
	onmakedefault.mockReset();
	onmakedefault.mockResolvedValue(1);
	onclose.mockReset();
});
afterEach(() => vi.restoreAllMocks());

describe('WindowSettings', () => {
	describe('showing the settings', () => {
		it('is a dialog titled Settings, with the title of the window above it', () => {
			open();

			const dialog = screen.getByRole('dialog', { name: 'Settings' });
			expect(dialog).toHaveTextContent('Library: A');
		});

		it('has a switch for each setting, set as the setting is', () => {
			open();

			expect(switchOf('Ask before removing')).toBeChecked();
			expect(switchOf('Show tips')).not.toBeChecked();
		});

		it('moves focus to the first switch, so the keyboard works at once', () => {
			open();

			expect(switchOf('Ask before removing')).toHaveFocus();
		});

		it('follows a setting that changes while it is open', async () => {
			const { rerender } = open();

			await rerender({ settings: [{ ...settings[0], value: false }, settings[1]] });

			expect(switchOf('Ask before removing')).not.toBeChecked();
		});
	});

	describe('closing without a save', () => {
		it.each([
			['the close button', () => fireEvent.click(button('Close'))],
			['Cancel', () => fireEvent.click(button('Cancel'))],
			['Escape', () => fireEvent.keyDown(window, { key: 'Escape' })]
		])('drops with %s what was changed, without a question', async (_how, close) => {
			open({ settings: withOwn('askBeforeRemoving') });
			await fireEvent.click(switchOf('Show tips'));
			await fireEvent.click(button('Reset to default: Ask before removing'));

			await close();
			await settled();

			expect(onclose).toHaveBeenCalledOnce();
			expect(onsave).not.toHaveBeenCalled();
		});
	});

	describe('Save', () => {
		it('has Cancel before it, and is the last button of the dialog', () => {
			open();

			expect(
				screen
					.getAllByRole('button')
					.map((each) => each.getAttribute('title') ?? each.textContent?.trim())
			).toEqual(['Close', 'Use as default', 'Cancel', 'Save']);
		});

		it('saves nothing before it is pressed', async () => {
			open();

			await fireEvent.click(switchOf('Show tips'));
			await settled();

			expect(switchOf('Show tips')).toBeChecked();
			expect(onsave).not.toHaveBeenCalled();
			expect(onclose).not.toHaveBeenCalled();
		});

		it('saves everything that was changed in one go, and closes the dialog', async () => {
			open({ settings: withOwn('askBeforeRemoving') });
			await fireEvent.click(switchOf('Show tips'));
			await fireEvent.click(button('Reset to default: Ask before removing'));

			await save();

			expect(onsave).toHaveBeenCalledExactlyOnceWith({
				showTips: true,
				askBeforeRemoving: undefined
			});
			expect(onclose).toHaveBeenCalledOnce();
		});

		it('only closes the dialog when nothing is changed, or all of it was changed back', async () => {
			open();
			await fireEvent.click(switchOf('Show tips'));
			await fireEvent.click(switchOf('Show tips'));

			await save();

			expect(onsave).not.toHaveBeenCalled();
			expect(onclose).toHaveBeenCalledOnce();
		});

		it('leaves the dialog open with what was changed when the save fails, says so, and can save again', async () => {
			onsave.mockRejectedValueOnce(noIpc());
			open();
			await fireEvent.click(switchOf('Show tips'));

			await save();

			expect(onclose).not.toHaveBeenCalled();
			expect(switchOf('Show tips')).toBeChecked();
			expect(saveFailure()).toHaveTextContent(FAILED);
			expect(saveFailure()).toHaveClass('select-text');

			await save();

			expect(saveFailureText()).toBe('');
			expect(onsave.mock.calls).toEqual([[{ showTips: true }], [{ showTips: true }]]);
			expect(onclose).toHaveBeenCalledOnce();
		});

		it('does not save twice or close while a save is under way, which nobody can undo', async () => {
			let finish = () => {};
			onsave.mockReturnValue(new Promise((resolve) => (finish = resolve)));
			open();
			await fireEvent.click(switchOf('Show tips'));

			await save();
			await save();
			await fireEvent.click(button('Cancel'));
			await fireEvent.keyDown(window, { key: 'Escape' });
			await useAsDefault(FOR_ALL);

			expect(onsave).toHaveBeenCalledOnce();
			expect(onmakedefault).not.toHaveBeenCalled();
			expect(onclose).not.toHaveBeenCalled();
			expect(button('Save')).toHaveAttribute('aria-disabled', 'true');
			expect(button('Cancel')).toHaveAttribute('aria-disabled', 'true');

			finish();
			await settled();
			expect(onclose).toHaveBeenCalledOnce();
		});
	});

	describe('what the user changes while a save is under way', () => {
		/** The disk is slow. Gives what ends each save. */
		const slowSaves = () => {
			const saves: { finish: () => void; fail: (reason: Error) => void }[] = [];
			onsave.mockImplementation(
				() => new Promise((finish, fail) => saves.push({ finish: () => finish(), fail }))
			);
			return saves;
		};
		const own = (setting: (typeof settings)[number], value: boolean) => ({
			...setting,
			value,
			own: true
		});

		it('keeps the dialog open with that change, for the next Save', async () => {
			const saves = slowSaves();
			const { rerender } = open();
			await fireEvent.click(switchOf('Show tips'));
			await save();

			await fireEvent.click(switchOf('Ask before removing'));
			await rerender({ settings: [settings[0], own(settings[1], true)] });
			saves[0].finish();
			await settled();

			expect(onclose).not.toHaveBeenCalled();
			expect(switchOf('Ask before removing')).not.toBeChecked();
			await save();
			expect(onsave).toHaveBeenLastCalledWith({ askBeforeRemoving: false });
			saves[1].finish();
			await settled();
			expect(onclose).toHaveBeenCalledOnce();
		});

		it('keeps it open when that is the same switch again, back to what it was', async () => {
			const saves = slowSaves();
			const { rerender } = open();
			await fireEvent.click(switchOf('Show tips'));
			await save();

			await fireEvent.click(switchOf('Show tips'));
			saves[0].finish();
			await rerender({ settings: [settings[0], own(settings[1], true)] });
			await settled();

			expect(onclose).not.toHaveBeenCalled();
			expect(switchOf('Show tips')).not.toBeChecked();
			await save();
			expect(onsave).toHaveBeenLastCalledWith({ showTips: false });
		});

		it('closes when a switch is back to what is being saved, and keeps that when the save fails', async () => {
			noIpc();
			const saves = slowSaves();
			const { rerender } = open();
			await fireEvent.click(switchOf('Show tips'));
			await save();
			const flipTwice = async () => {
				await rerender({ settings: [settings[0], own(settings[1], true)] });
				await fireEvent.click(switchOf('Show tips'));
				await fireEvent.click(switchOf('Show tips'));
			};

			await flipTwice();
			await rerender({ settings });
			saves[0].fail(new Error('disk full'));
			await settled();
			expect(saveFailureText()).toBe(FAILED);
			expect(switchOf('Show tips')).toBeChecked();

			await save();
			await flipTwice();
			saves[1].finish();
			await settled();
			expect(onsave.mock.calls).toEqual([[{ showTips: true }], [{ showTips: true }]]);
			expect(onclose).toHaveBeenCalledOnce();
		});
	});

	describe('a default that changes while the dialog is open', () => {
		const withDefault = (askBeforeRemoving: boolean, showTips: boolean) => ({
			settings: [
				{ ...settings[0], value: askBeforeRemoving, fallback: askBeforeRemoving },
				{ ...settings[1], value: showTips, fallback: showTips }
			]
		});

		it('leaves what the user changed, and shows in the other settings', async () => {
			const { rerender } = open();
			await fireEvent.click(switchOf('Show tips'));

			await rerender(withDefault(false, false));
			expect(switchOf('Show tips')).toBeChecked();
			expect(switchOf('Ask before removing')).not.toBeChecked();

			await save();
			expect(onsave).toHaveBeenCalledExactlyOnceWith({ showTips: true });
		});

		it('keeps what the user changed as the own value, also when the default is the same by then', async () => {
			const { rerender } = open();
			await fireEvent.click(switchOf('Show tips'));

			await rerender(withDefault(true, true));
			await save();

			expect(onsave).toHaveBeenCalledExactlyOnceWith({ showTips: true });
		});
	});

	describe('the value of a window of its own', () => {
		const resetShowTips = () =>
			fireEvent.click(screen.getByRole('button', { name: 'Reset to default: Show tips' }));

		it('shows no mark and no reset button for a setting that follows the default', () => {
			open();

			for (const label of ['Ask before removing', 'Show tips']) {
				expect(marksIn(rowOf(label))).toHaveLength(0);
				expect(resetIn(rowOf(label))).not.toBeInTheDocument();
			}
		});

		it('shows a mark and a reset button for a setting the window has its own value of, and for no other', () => {
			open({ settings: withOwn('showTips') });

			expect(marksIn(rowOf('Show tips'))).toHaveLength(1);
			expect(resetIn(rowOf('Show tips'))).toBeInTheDocument();
			expect(marksIn(rowOf('Ask before removing'))).toHaveLength(0);
			expect(resetIn(rowOf('Ask before removing'))).not.toBeInTheDocument();
		});

		it('names the setting on its reset button, so a list of them can be told apart', () => {
			open({ settings: withOwn('askBeforeRemoving', 'showTips') });

			expect(
				screen.getByRole('button', { name: 'Reset to default: Ask before removing' })
			).toBeInTheDocument();
			expect(
				screen.getByRole('button', { name: 'Reset to default: Show tips' })
			).toBeInTheDocument();
		});

		it('shows them for a change too, as it will be after Save, and the reset button undoes it', async () => {
			open();
			await fireEvent.click(switchOf('Show tips'));
			expect(marksIn(rowOf('Show tips'))).toHaveLength(1);

			await resetShowTips();

			expect(switchOf('Show tips')).not.toBeChecked();
			expect(marksIn(rowOf('Show tips'))).toHaveLength(0);
			await save();
			expect(onsave).not.toHaveBeenCalled();
		});

		it('goes back to the default with the reset button, which waits for Save', async () => {
			open({
				settings: [settings[0], { ...settings[1], value: true, own: true, fallback: false }]
			});

			await resetShowTips();

			expect(switchOf('Show tips')).not.toBeChecked();
			expect(onsave).not.toHaveBeenCalled();
			await save();
			expect(onsave).toHaveBeenCalledExactlyOnceWith({ showTips: undefined });
		});

		it('keeps the focus in the row after a reset, though the reset button goes', async () => {
			open({ settings: withOwn('showTips') });
			screen.getByRole('button', { name: 'Reset to default: Show tips' }).focus();

			await resetShowTips();

			expect(resetIn(rowOf('Show tips'))).not.toBeInTheDocument();
			expect(switchOf('Show tips')).toHaveFocus();
		});
	});

	describe('using the values of this window as the default', () => {
		const opener = () => button('Use as default');

		it('is one button with a menu, which the keyboard opens and closes without closing the dialog', async () => {
			open();
			expect(opener()).toHaveAttribute('aria-haspopup', 'menu');
			expect(opener()).toHaveAttribute('aria-expanded', 'false');
			opener().focus();

			await fireEvent.click(opener());

			expect(opener()).toHaveAttribute('aria-expanded', 'true');
			const menu = screen.getByRole('menu', { name: 'Use as default' });
			const choices = within(menu).getAllByRole('menuitem');
			expect(choices.map((choice) => choice.textContent?.trim())).toEqual([FOR_NEW, FOR_ALL]);
			expect(choices[0]).toHaveFocus();
			await fireEvent.keyDown(choices[0], { key: 'Escape' });
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
			expect(opener()).toHaveFocus();
			expect(onclose).not.toHaveBeenCalled();
		});

		it('gets the focus back from the menu, also after a press that gives it none', async () => {
			open();
			expect(switchOf('Ask before removing')).toHaveFocus();

			await useAsDefault(FOR_NEW);

			expect(opener()).toHaveFocus();
		});

		it('closes the menu with a second press on the button', async () => {
			open();
			const press = async () => {
				await fireEvent.pointerDown(opener());
				await fireEvent.click(opener());
			};

			await press();
			expect(screen.getByRole('menu')).toBeInTheDocument();
			await press();
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
			await press();
			expect(screen.getByRole('menu')).toBeInTheDocument();
		});

		it.each([
			[FOR_NEW, false, 1, 'Used for 1 window'],
			[FOR_ALL, true, 3, 'Used for 3 windows']
		])(
			'"%s" saves what was changed first, then makes it the default, and says for how many windows',
			async (choice, everyWindow, windowCount, line) => {
				const order: string[] = [];
				onsave.mockImplementation(async () => void order.push('save'));
				onmakedefault.mockImplementation(async () => {
					order.push('default');
					return windowCount;
				});
				open();
				await fireEvent.click(switchOf('Show tips'));

				await useAsDefault(choice);

				expect(onsave).toHaveBeenCalledExactlyOnceWith({ showTips: true });
				expect(onmakedefault).toHaveBeenCalledExactlyOnceWith(everyWindow);
				expect(order).toEqual(['save', 'default']);
				expect(usedFor()).toBe(line);
				expect(onclose).not.toHaveBeenCalled();
			}
		);

		it('does not save what the user changed there again, and keeps what came after it', async () => {
			let finish = () => {};
			onsave.mockReturnValueOnce(new Promise((resolve) => (finish = resolve)));
			open();
			await fireEvent.click(switchOf('Show tips'));
			await useAsDefault(FOR_NEW);
			await fireEvent.click(switchOf('Ask before removing'));
			finish();
			await settled();

			await save();

			expect(onsave.mock.calls).toEqual([[{ showTips: true }], [{ askBeforeRemoving: false }]]);
		});

		it('makes the default without a save when nothing is changed', async () => {
			open({ settings: withOwn('showTips') });

			await useAsDefault(FOR_NEW);

			expect(onsave).not.toHaveBeenCalled();
			expect(onmakedefault).toHaveBeenCalledOnce();
		});

		it('takes the line away with the next change, as that is not the default yet', async () => {
			open();
			await useAsDefault(FOR_ALL);
			expect(usedFor()).not.toBe('');

			await fireEvent.click(switchOf('Show tips'));

			expect(usedFor()).toBe('');
		});

		it('is not made when the window can not be saved, and the dialog says so', async () => {
			onsave.mockRejectedValue(noIpc());
			open();
			await fireEvent.click(switchOf('Show tips'));

			await useAsDefault(FOR_ALL);

			expect(onmakedefault).not.toHaveBeenCalled();
			expect(saveFailureText()).toBe(FAILED);
			expect(usedFor()).toBe('');
			expect(switchOf('Show tips')).toBeChecked();
		});

		it.each([FOR_NEW, FOR_ALL])(
			'says it when "%s" can not be saved, and leaves the switches alone',
			async (choice) => {
				onmakedefault.mockRejectedValue(noIpc());
				open();

				await useAsDefault(choice);

				expect(saveFailureText()).toBe(FAILED);
				expect(switchOf('Ask before removing')).toBeChecked();
				expect(switchOf('Show tips')).not.toBeChecked();
			}
		);
	});

	describe('shared settings', () => {
		it('shows no mark, no reset button and no "Use as default" when every setting is shared', () => {
			open({ settings: [sharedSetting] });

			expect(marksIn(rowOf('Snap windows'))).toHaveLength(0);
			expect(screen.queryByRole('button', { name: /^Reset to default/ })).not.toBeInTheDocument();
			expect(screen.queryByRole('button', { name: 'Use as default' })).not.toBeInTheDocument();
		});

		it('keeps a shared setting out of the marks and the reset buttons next to settings of the window', () => {
			open({ settings: [sharedSetting, ...withOwn('showTips')] });

			expect(marksIn(rowOf('Snap windows'))).toHaveLength(0);
			expect(resetIn(rowOf('Snap windows'))).not.toBeInTheDocument();
			expect(resetIn(rowOf('Show tips'))).toBeInTheDocument();
			expect(button('Use as default')).toBeInTheDocument();
		});

		it('saves a shared setting like any other', async () => {
			open({ settings: [sharedSetting] });

			await fireEvent.click(switchOf('Snap windows'));
			expect(onsave).not.toHaveBeenCalled();
			await save();

			expect(onsave).toHaveBeenCalledExactlyOnceWith({ 'ui.snapWindows': false });
		});
	});

	describe('the page of the module', () => {
		const color: ShownSetting = {
			key: 'color',
			label: 'Color',
			kind: 'choice',
			value: 'red',
			choices: [
				{ value: 'red', label: 'Red' },
				{ value: 'blue', label: 'Blue' }
			],
			onPage: true,
			own: false,
			fallback: 'red'
		};
		let onPage: PageSettings;
		const content = createRawSnippet<[PageSettings]>((pageSettings) => ({
			render: () => {
				onPage = pageSettings();
				return '<iframe title="page"></iframe>';
			}
		}));
		const page = { height: 160, content };
		const frame = () => screen.getByTitle('page');
		const pageArea = () => screen.getByRole('group', { name: 'Library: A' });

		it('has the height that the module asked for, below the settings and above the buttons', () => {
			open({ page });

			const place = pageArea();
			expect(place).toHaveStyle({ height: '160px' });
			expect(place).toHaveClass('box-content', 'overflow-hidden');
			const { compareDocumentPosition } = Node.prototype;
			const isBefore = (first: Element, second: Element) =>
				Boolean(compareDocumentPosition.call(first, second) & Node.DOCUMENT_POSITION_FOLLOWING);
			expect(isBefore(rowOf('Show tips'), frame())).toBe(true);
			expect(isBefore(frame(), button('Save'))).toBe(true);
		});

		it('has every setting with its value now, and the dialog leaves out what the page shows', async () => {
			const { rerender } = open({ page, settings: [...settings, color] });

			expect(screen.queryByText('Color')).not.toBeInTheDocument();
			expect(onPage.values).toEqual({ askBeforeRemoving: true, showTips: false, color: 'red' });
			await rerender({ settings: [...settings, { ...color, value: 'blue' }] });
			expect(onPage.values).toMatchObject({ color: 'blue' });
		});

		it('keeps no place for a mark when only the page has settings of the window', () => {
			const { container } = open({ page, settings: [sharedSetting, color] });

			expect(rowOf('Snap windows').children).toHaveLength(1);
			expect(container.querySelector('ul')).not.toBeEmptyDOMElement();
			expect(button('Use as default')).toBeInTheDocument();
		});

		it('keeps what the page saves until Save, and the page reads it back', async () => {
			open({ page, settings: [...settings, color] });

			onPage.save('color', 'blue');
			onPage.save('showTips', true);
			await settled();

			expect(onPage.values).toEqual({ askBeforeRemoving: true, showTips: true, color: 'blue' });
			expect(switchOf('Show tips')).toBeChecked();
			expect(onsave).not.toHaveBeenCalled();
			await save();
			expect(onsave).toHaveBeenCalledExactlyOnceWith({ color: 'blue', showTips: true });
		});

		it('leaves the line and the values as they are when the page saves what it shows', async () => {
			open({ page, settings: [...settings, color] });
			onPage.save('color', 'blue');
			await useAsDefault(FOR_ALL);
			const { values } = onPage;

			onPage.save('color', onPage.values.color);

			expect(onPage.values).toBe(values);
			expect(usedFor()).not.toBe('');
		});

		it('drops what the page saved with Cancel', async () => {
			open({ page, settings: [...settings, color] });
			onPage.save('color', 'blue');

			await fireEvent.click(button('Cancel'));

			expect(onclose).toHaveBeenCalledOnce();
			expect(onsave).not.toHaveBeenCalled();
		});

		it('refuses from the page what a setting does not take', async () => {
			open({ page, settings: [...settings, color] });

			for (const [key, value] of [
				['color', 'green'],
				['color', 7],
				['showTips', 'yes'],
				['constructor', true]
			] as const) {
				expect(() => onPage.save(key, value)).toThrow(
					expect.objectContaining({ kind: 'wrongPayload' })
				);
			}
			await save();

			expect(onsave).not.toHaveBeenCalled();
		});

		it.each([
			['Escape', () => fireEvent.keyDown(window, { key: 'Escape' })],
			['Escape in the page', () => onPage.close()],
			['the close button', () => fireEvent.click(button('Close'))],
			['Cancel', () => fireEvent.click(button('Cancel'))]
		])(
			'closes with %s on something unsaved in the page, without a question',
			async (_how, close) => {
				open({ page });
				onPage.setUnsaved(true);

				await close();

				expect(onclose).toHaveBeenCalledOnce();
				expect(screen.getAllByRole('dialog')).toHaveLength(1);
			}
		);

		it.each([
			['Save', save],
			[FOR_NEW, () => useAsDefault(FOR_NEW)],
			[FOR_ALL, () => useAsDefault(FOR_ALL)]
		])(
			'goes to the page instead of "%s" while that has something unsaved',
			async (_name, press) => {
				open({ page });
				await fireEvent.click(switchOf('Show tips'));
				onPage.setUnsaved(true);

				await press();

				expect(onsave).not.toHaveBeenCalled();
				expect(onmakedefault).not.toHaveBeenCalled();
				expect(onclose).not.toHaveBeenCalled();
				expect(frame()).toHaveFocus();
			}
		);

		it('stays open when the page gets something unsaved while a save is under way', async () => {
			let finish = () => {};
			onsave.mockReturnValue(new Promise((resolve) => (finish = resolve)));
			open({ page });
			await fireEvent.click(switchOf('Show tips'));
			await save();

			onPage.setUnsaved(true);
			finish();
			await settled();

			expect(onclose).not.toHaveBeenCalled();
			onPage.setUnsaved(false);
			await save();
			expect(onclose).toHaveBeenCalledOnce();
		});

		it('hears what the page still has to tell before it saves', async () => {
			open({ page, settings: [...settings, color] });
			onPage.beforeSave(async () => {
				await settled();
				onPage.save('color', 'blue');
			});

			await save();
			await settled();

			expect(onsave).toHaveBeenCalledExactlyOnceWith({ color: 'blue' });
		});

		describe('and the keyboard', () => {
			const shiftTab = { key: 'Tab', shiftKey: true };
			const afterPage = () => pageArea().nextElementSibling!;

			it('goes on to the button after the page', async () => {
				open({ page });

				await fireEvent.focus(afterPage());

				expect(button('Use as default')).toHaveFocus();
			});

			it('goes on to Cancel when every setting is shared', async () => {
				open({ page, settings: [sharedSetting] });

				await fireEvent.focus(afterPage());

				expect(button('Cancel')).toHaveFocus();
			});

			// Only the browser can go back to the last control in the page, and it goes from the focus.
			it.each([
				['with Shift+Tab', shiftTab],
				['in WebKitGTK, which gives it no name', { ...shiftTab, key: 'Unidentified', code: 'Tab' }]
			])('goes back from right after the page %s', async (_name, key) => {
				open({ page });
				button('Use as default').focus();

				expect(await fireEvent.keyDown(document.activeElement!, key)).toBe(true);

				expect(afterPage()).toHaveFocus();
			});

			it('leaves the other steps back to the browser', async () => {
				open({ page });
				for (const control of [button('Save'), switchOf('Show tips')]) {
					control.focus();

					expect(await fireEvent.keyDown(control, shiftTab)).toBe(true);

					expect(control).toHaveFocus();
				}
			});

			it('starts at the page when that has all settings, and on none of the buttons', async () => {
				open({ page, settings: [color] });
				await settled();

				expect(pageArea()).toHaveFocus();
			});
		});

		describe('that is not there', () => {
			const field = () => screen.queryByRole('combobox', { name: 'Color' });

			it('has its settings in the form, in its place, until it is', async () => {
				open({ page, settings: [...settings, color] });
				expect(field()).not.toBeInTheDocument();
				const place = pageArea();
				const theFrame = frame();

				onPage.setMissing(true);

				await waitFor(() => expect(field()).toBeInTheDocument());
				expect(place).toContainElement(field());
				expect(place).toHaveStyle({ height: '160px' });
				expect(place.firstElementChild).toHaveClass('overflow-y-auto');
				await fireEvent.change(field()!, { target: { value: 'blue' } });

				onPage.setMissing(false);
				await waitFor(() => expect(field()).not.toBeInTheDocument());
				expect(frame()).toBe(theFrame);
				expect(onPage.values).toMatchObject({ color: 'blue' });
			});

			it('keeps what is being typed there when the page comes after all', async () => {
				const greeting: ShownSetting = {
					key: 'greeting',
					label: 'Greeting',
					kind: 'text',
					value: 'Hello',
					maxLength: 20,
					onPage: true,
					own: false,
					fallback: 'Hello'
				};
				open({ page, settings: [greeting] });
				onPage.setMissing(true);
				const typed = await screen.findByRole('textbox', { name: 'Greeting' });
				typed.focus();
				await fireEvent.input(typed, { target: { value: 'Hey' } });

				onPage.setMissing(false);

				await waitFor(() => expect(typed).not.toBeInTheDocument());
				await save();
				expect(onsave).toHaveBeenCalledExactlyOnceWith({ greeting: 'Hey' });
			});

			it('says why at the same place as before, above the form', async () => {
				open({ page, settings: [color] });
				const message = frame().parentElement!;
				const classes = message.className;
				expect(classes).toBe('');
				expect(message.parentElement).toHaveClass('[scrollbar-gutter:stable_both-edges]');

				onPage.setMissing(true);
				await settled();

				expect(frame().parentElement).toBe(message);
				expect(message.className).toBe(classes);
			});

			it('marks the own value of a window there, and resets it', async () => {
				open({ page, settings: [sharedSetting, { ...color, own: true }] });

				onPage.setMissing(true);

				await fireEvent.click(await screen.findByRole('button', { name: /Color/ }));
				await save();
				expect(onsave).toHaveBeenCalledExactlyOnceWith({ color: undefined });
			});

			it('leaves the focus where it is', async () => {
				open({ page, settings: [...settings, color] });
				switchOf('Show tips').focus();

				onPage.setMissing(true);

				await waitFor(() => expect(field()).toBeInTheDocument());
				expect(switchOf('Show tips')).toHaveFocus();
			});

			it('has nothing unsaved', async () => {
				open({ page });
				onPage.setUnsaved(true);
				onPage.setMissing(true);

				await useAsDefault(FOR_NEW);
				expect(onmakedefault).toHaveBeenCalledOnce();
				await save();
				expect(onclose).toHaveBeenCalledOnce();
			});
		});

		describe('that takes the focus', () => {
			const CLOSED = /kept taking the keyboard/;

			it('gives it back to the control that had it', async () => {
				open({ page });
				button('Save').focus();

				frame().focus();
				await settled();

				expect(button('Save')).toHaveFocus();
				expect(screen.queryByText(CLOSED)).not.toBeInTheDocument();
			});

			it('is closed when it goes on, with its settings in the form', async () => {
				open({ page, settings: [...settings, color] });
				button('Save').focus();
				const theFrame = frame();

				for (let time = 0; time < 6; time++) {
					theFrame.focus();
					await settled();
				}

				expect(screen.getByText(CLOSED)).toBeInTheDocument();
				expect(screen.queryByTitle('page')).not.toBeInTheDocument();
				expect(screen.getByRole('combobox', { name: 'Color' })).toBeInTheDocument();
				expect(button('Save')).toHaveFocus();
			});

			it('keeps it when a button of the dialog sent the user there', async () => {
				open({ page });
				onPage.setUnsaved(true);
				button('Save').focus();

				await fireEvent.click(button('Save'));
				await settled();

				expect(frame()).toHaveFocus();
			});

			it('keeps it when the user went there with Tab', async () => {
				open({ page });

				await fireEvent.keyDown(switchOf('Show tips'), { key: 'Tab' });
				frame().focus();
				await settled();

				expect(frame()).toHaveFocus();
			});

			it('keeps it when the pointer is on it, which presses there without a word to the app', async () => {
				open({ page });
				const place = pageArea();
				await fireEvent.pointerEnter(place);

				frame().focus();
				await settled();
				expect(frame()).toHaveFocus();

				await fireEvent.pointerLeave(place);
				button('Save').focus();
				frame().focus();
				await settled();
				expect(button('Save')).toHaveFocus();
			});

			describe('for a user who works by touch, which the app hears nothing of in a page', () => {
				afterEach(() => fireEvent.pointerDown(document.body, { pointerType: 'mouse' }));

				it('keeps it', async () => {
					open({ page });
					await fireEvent.pointerDown(switchOf('Show tips'), { pointerType: 'touch' });

					frame().focus();
					await settled();

					expect(frame()).toHaveFocus();
				});

				it('keeps it when only the dialog was opened by touch', async () => {
					await fireEvent.pointerDown(document.body, { pointerType: 'touch' });
					open({ page });
					switchOf('Show tips').focus();

					frame().focus();
					await settled();

					expect(frame()).toHaveFocus();
				});

				it('gives it back once the user has taken the mouse again', async () => {
					await fireEvent.pointerDown(document.body, { pointerType: 'touch' });
					open({ page });
					await fireEvent.pointerDown(switchOf('Show tips'), { pointerType: 'mouse' });
					switchOf('Show tips').focus();

					frame().focus();
					await settled();

					expect(switchOf('Show tips')).toHaveFocus();
				});
			});
		});
	});

	describe('keeping every control in its place', () => {
		const longLabel = 'Ask before removing an item from a folder when the folder is shared';

		/** What a row is made of, as the same elements, so a part that comes and goes has a place that stays. */
		const partsOf = (row: HTMLElement) => Array.from(row.children);

		it('has one place for both messages from the start, which only gets their text', async () => {
			onsave.mockRejectedValueOnce(noIpc());
			open();
			const place = saveFailure().parentElement!;
			const before = Array.from(place.children);
			expect(before).toContain(screen.getByRole('status'));
			expect(place).toHaveClass('h-8', 'overflow-hidden');

			await fireEvent.click(switchOf('Show tips'));
			await save();
			expect(saveFailureText()).not.toBe('');
			expect(Array.from(place.children)).toEqual(before);

			await useAsDefault(FOR_NEW);
			expect(usedFor()).not.toBe('');
			expect(saveFailureText()).toBe('');
			expect(Array.from(place.children)).toEqual(before);
		});

		it('keeps every part of a row as the same element, in the same order, when the mark and the reset button come and go', async () => {
			const { rerender } = open({ settings: [{ ...settings[0], label: longLabel }, settings[1]] });
			const row = rowOf(longLabel);
			const before = partsOf(row);
			const switchBefore = switchOf(longLabel);

			await rerender({ settings: [{ ...settings[0], label: longLabel, own: true }, settings[1]] });
			expect(marksIn(row)).toHaveLength(1);
			expect(partsOf(row)).toEqual(before);
			await rerender({ settings: [{ ...settings[0], label: longLabel }, settings[1]] });

			expect(marksIn(row)).toHaveLength(0);
			expect(partsOf(row)).toEqual(before);
			expect(switchOf(longLabel)).toBe(switchBefore);
		});

		it('gives the mark and the reset button a place of a fixed size that is there with and without them', async () => {
			const { rerender } = open();
			const [markPlace, , resetPlace] = partsOf(rowOf('Show tips'));

			expect(markPlace).toHaveClass('shrink-0', 'h-2', 'w-2');
			expect(resetPlace).toHaveClass('shrink-0', 'size-6');
			expect(markPlace).toBeEmptyDOMElement();
			expect(resetPlace).toBeEmptyDOMElement();
			await rerender({ settings: withOwn('showTips') });

			expect(partsOf(rowOf('Show tips'))[0]).toBe(markPlace);
			expect(partsOf(rowOf('Show tips'))[2]).toBe(resetPlace);
			expect(resetPlace).toContainElement(resetIn(rowOf('Show tips')));
		});

		it('lets a long label wrap in its own part, with the switch and the reset button on its first line', () => {
			open({ settings: [{ ...settings[0], label: longLabel, own: true }] });

			const row = rowOf(longLabel);
			expect(row).toHaveClass('items-start');
			const [markPlace, label, resetPlace] = partsOf(row);
			expect(label).toHaveClass('min-w-0', 'flex-1');
			expect(label.querySelector('span:last-child')).toHaveClass('wrap-anywhere');
			expect(markPlace).toHaveClass('shrink-0');
			expect(resetPlace).toHaveClass('shrink-0');
		});

		it('gives a shared setting the same parts when settings of the window sit next to it, so the switches line up', () => {
			open({ settings: [sharedSetting, ...settings] });

			const parts = (label: string) => partsOf(rowOf(label)).map((part) => part.tagName);
			expect(parts('Snap windows')).toEqual(parts('Show tips'));
		});

		it('shows a dialog of only shared settings as it was, without the places for a mark and a reset button', () => {
			open({ settings: [sharedSetting] });

			expect(partsOf(rowOf('Snap windows'))).toHaveLength(1);
		});

		it('puts Cancel and Save together on a line of their own in a small dialog, whatever the language says', () => {
			open();

			const together = button('Save').parentElement!;
			expect(Array.from(together.children)).toEqual([button('Cancel'), button('Save')]);
			expect(together.parentElement).toHaveClass('flex-wrap');
		});
	});
});

describe('WindowSettings with numbers, choices and texts', () => {
	const gain: ShownSetting = {
		kind: 'number',
		key: 'gain',
		label: 'Gain',
		value: 0,
		minimum: -12,
		maximum: 12,
		step: 0.5,
		unit: 'dB',
		own: false,
		fallback: 0
	};
	const order: ShownSetting = {
		kind: 'choice',
		key: 'order',
		label: 'Order',
		value: 'title',
		choices: [
			{ value: 'title', label: 'Title' },
			{ value: 'artist', label: 'Artist' }
		],
		own: false,
		fallback: 'title'
	};
	const greeting: ShownSetting = {
		kind: 'text',
		key: 'greeting',
		label: 'Greeting',
		value: 'Hello',
		maxLength: 8,
		own: false,
		fallback: 'Hello'
	};
	const fields = [gain, order, greeting];
	const numberError = 'Enter a number from -12 to 12, in steps of 0.5.';
	const textError = 'Use at most 8 characters.';
	const groupedError = {
		en: 'Type the number without a thousands sign: 1000, not 1,000.',
		nl: 'Typ het getal zonder duizendtalteken: 1000, niet 1.000.'
	};
	const delay: ShownSetting = {
		kind: 'number',
		key: 'delay',
		label: 'Delay',
		value: 5,
		minimum: 0,
		maximum: 100_000,
		step: 0.001,
		own: false,
		fallback: 5
	};

	const field = (name: string) => screen.getByRole('textbox', { name }) as HTMLInputElement;
	const list = (name: string) => screen.getByRole('combobox', { name }) as HTMLSelectElement;
	const rowOfControl = (control: HTMLElement) => control.closest('li') as HTMLElement;
	/** What the field says is wrong, which a screen reader hears when it shows. */
	const errorOf = (input: HTMLInputElement) =>
		(within(rowOfControl(input)).getByRole('alert').textContent ?? '').trim();

	/** What a browser does for typing and then Enter, or leaving the field. */
	async function enter(input: HTMLInputElement, text: string) {
		await fireEvent.input(input, { target: { value: text } });
		await fireEvent.change(input);
	}

	/** What Save then sends. Without anything to save it sends nothing. */
	async function expectSaved(...saves: SettingChanges[]) {
		expect(onsave).not.toHaveBeenCalled();
		await save();
		expect(onsave.mock.calls).toEqual(saves.map((changes) => [changes]));
	}

	beforeEach(() => overwriteGetLocale(() => 'en'));
	afterEach(() => overwriteGetLocale(() => 'en'));

	it('shows a number with its unit, a choice as a list and a text as one line, each under its label', () => {
		open({ settings: fields });

		expect(field('Gain')).toHaveValue('0');
		expect(field('Gain')).toHaveAttribute('inputmode', 'decimal');
		expect(field('Gain')).toHaveAccessibleDescription('dB');
		expect(list('Order')).toHaveValue('title');
		expect(
			within(list('Order'))
				.getAllByRole('option')
				.map((option) => option.textContent)
		).toEqual(['Title', 'Artist']);
		expect(field('Greeting')).toHaveValue('Hello');
		expect(screen.getByText('dB')).toBeInTheDocument();
	});

	it('moves focus to the first field', () => {
		open({ settings: fields });

		expect(field('Gain')).toHaveFocus();
	});

	it('moves focus to the list when that comes first', () => {
		open({ settings: [order, gain] });

		expect(list('Order')).toHaveFocus();
	});

	it.each([
		['-11.5', -11.5],
		['12', 12],
		[' +3,5 ', 3.5],
		['.5', 0.5]
	])('saves the number typed as %j', async (text, value) => {
		open({ settings: fields });

		await enter(field('Gain'), text);

		expect(errorOf(field('Gain'))).toBe('');
		await expectSaved({ gain: value });
	});

	it('writes a number back in its short form', async () => {
		open({ settings: fields });

		await enter(field('Gain'), '3,50');

		expect(field('Gain')).toHaveValue('3.5');
	});

	it('saves nothing for the number that is there already', async () => {
		open({ settings: fields });

		await enter(field('Gain'), '0,0');

		expect(field('Gain')).toHaveValue('0');
		await expectSaved();
	});

	it.each(['13', '-12.5', '0.25', 'loud', '', '1e1', '1.000,5'])(
		'says what is wrong with %j at the field, which Save goes to, and saves nothing',
		async (text) => {
			open({ settings: fields });

			await enter(field('Gain'), text);

			expect(errorOf(field('Gain'))).toBe(numberError);
			expect(field('Gain')).toHaveAttribute('aria-invalid', 'true');
			expect(field('Gain')).toHaveAccessibleDescription(`dB ${numberError}`);
			expect(field('Gain')).toHaveValue(text);
			await expectSaved();
			expect(field('Gain')).toHaveFocus();
			expect(onclose).not.toHaveBeenCalled();
		}
	);

	it.each([
		['en', '1,000'],
		['en', '10,000'],
		['en', ' -2,500 '],
		['nl', '1.000'],
		['nl', '+12.500']
	] as const)(
		'does not read the thousands sign of %s in %j as a decimal sign',
		async (locale, text) => {
			overwriteGetLocale(() => locale);
			open({ settings: [delay] });

			await enter(field('Delay'), text);

			expect(errorOf(field('Delay'))).toBe(groupedError[locale]);
			expect(field('Delay')).toHaveAttribute('aria-invalid', 'true');
			expect(field('Delay')).toHaveValue(text);
			await expectSaved();
		}
	);

	// Only a 0 before the sign, or nothing, or other than three digits after it: no thousands.
	it.each([
		['en', '0,125', 0.125],
		['en', ',125', 0.125],
		['en', '1.000', 1],
		['en', '2,5000', 2.5],
		['nl', '0.125', 0.125],
		['nl', '1,000', 1]
	] as const)('saves in %s the decimals of %j', async (locale, text, value) => {
		overwriteGetLocale(() => locale);
		open({ settings: [delay] });

		await enter(field('Delay'), text);

		await expectSaved({ delay: value });
	});

	it('takes the error away when the user types on', async () => {
		open({ settings: fields });
		await enter(field('Gain'), '13');

		await fireEvent.input(field('Gain'), { target: { value: '1' } });

		expect(errorOf(field('Gain'))).toBe('');
		expect(field('Gain')).not.toHaveAttribute('aria-invalid', 'true');
	});

	it('saves a text, also an empty one', async () => {
		open({ settings: fields });

		await enter(field('Greeting'), '');

		await expectSaved({ greeting: '' });
	});

	it('says that a text is too long, and saves nothing', async () => {
		open({ settings: fields });

		await enter(field('Greeting'), 'Good day!');

		expect(errorOf(field('Greeting'))).toBe(textError);
		expect(field('Greeting')).toHaveAttribute('aria-invalid', 'true');
		expect(field('Greeting')).toHaveValue('Good day!');
		await expectSaved();
	});

	it('does not cut off what is typed or pasted, which would lose it without a word', () => {
		open({ settings: fields });

		expect(field('Greeting')).not.toHaveAttribute('maxlength');
	});

	it('saves a choice', async () => {
		open({ settings: fields });

		await fireEvent.change(list('Order'), { target: { value: 'artist' } });

		await expectSaved({ order: 'artist' });
	});

	it('keeps every field as it is when the save fails', async () => {
		onsave.mockRejectedValue(noIpc());
		open({ settings: fields });
		await enter(field('Gain'), '3');
		await enter(field('Greeting'), 'Hi');
		await fireEvent.change(list('Order'), { target: { value: 'artist' } });

		await expectSaved({ gain: 3, greeting: 'Hi', order: 'artist' });

		expect(field('Gain')).toHaveValue('3');
		expect(field('Greeting')).toHaveValue('Hi');
		expect(list('Order')).toHaveValue('artist');
		expect(screen.getByText(FAILED)).toBeInTheDocument();
	});

	it('shows a default that changes while it is open, but not over a wrong entry or what is being typed', async () => {
		const { rerender } = open({ settings: [...fields, delay] });
		await enter(field('Gain'), '13');
		await fireEvent.input(field('Greeting'), { target: { value: 'Hey' } });

		await rerender({
			settings: [
				{ ...gain, value: 6, fallback: 6 },
				{ ...order, value: 'artist', fallback: 'artist' },
				{ ...greeting, value: 'Hi', fallback: 'Hi' },
				{ ...delay, value: 7, fallback: 7 }
			]
		});

		expect(field('Gain')).toHaveValue('13');
		expect(errorOf(field('Gain'))).toBe(numberError);
		expect(list('Order')).toHaveValue('artist');
		expect(field('Greeting')).toHaveValue('Hey');
		expect(field('Delay')).toHaveValue('7');
	});

	it('keeps what is being typed when another setting changes', async () => {
		const { rerender } = open({ settings: fields });
		await fireEvent.input(field('Greeting'), { target: { value: 'Hey' } });

		await rerender({ settings: [{ ...gain, value: 6 }, { ...order }, { ...greeting }] });

		expect(field('Greeting')).toHaveValue('Hey');
	});

	// The field keeps the focus in the page then, and a browser sends no change event.
	it('keeps what was typed when the user goes to another app', async () => {
		open({ settings: fields });
		field('Greeting').focus();
		await fireEvent.input(field('Greeting'), { target: { value: 'Hey' } });

		await fireEvent.blur(field('Greeting'));

		expect(field('Greeting')).toHaveFocus();
		await expectSaved({ greeting: 'Hey' });
	});

	it('saves nothing of what was being typed when the dialog closes', async () => {
		const { unmount } = open({ settings: fields });
		await fireEvent.input(field('Greeting'), { target: { value: 'Hey' } });

		unmount();
		await settled();

		expect(onsave).not.toHaveBeenCalled();
	});

	it.each([
		['a value of its own', '6'],
		['a wrong entry', '99']
	])('resets a field with %s, and keeps the focus in its row', async (_what, text) => {
		open({ settings: [{ ...gain, value: 5, own: true }, order, greeting] });
		await enter(field('Gain'), text);

		await fireEvent.click(button('Reset to default: Gain'));

		expect(field('Gain')).toHaveValue('0');
		expect(field('Gain')).toHaveFocus();
		expect(errorOf(field('Gain'))).toBe('');
		await expectSaved({ gain: undefined });
	});

	it('gives a window no value of its own for an entry of what a reset just put there', async () => {
		open({ settings: [{ ...gain, value: 5, own: true }, order, greeting] });
		await fireEvent.click(button('Reset to default: Gain'));

		await enter(field('Gain'), '+0');

		expect(field('Gain')).toHaveValue('0');
		await expectSaved({ gain: undefined });
	});

	it('stays open with what the user types while a save is under way', async () => {
		let finish = () => {};
		onsave.mockReturnValueOnce(new Promise((resolve) => (finish = resolve)));
		open({ settings: fields });
		await enter(field('Gain'), '3');
		await save();

		await fireEvent.input(field('Greeting'), { target: { value: 'Hi' } });
		finish();
		await settled();

		expect(onclose).not.toHaveBeenCalled();
		expect(field('Greeting')).toHaveValue('Hi');
		await fireEvent.change(field('Greeting'));
		await save();
		expect(onsave).toHaveBeenLastCalledWith({ greeting: 'Hi' });
		expect(onclose).toHaveBeenCalledOnce();
	});

	describe('when an update of the module changes its settings meanwhile', () => {
		const quieter: ShownSetting = { ...gain, maximum: 6 };
		const shorter: ShownSetting = { ...greeting, maxLength: 5 };
		const withoutArtist: ShownSetting = {
			...order,
			choices: [
				{ value: 'title', label: 'Title' },
				{ value: 'album', label: 'Album' }
			]
		};

		it.each([
			['Save', save],
			[FOR_NEW, () => useAsDefault(FOR_NEW)]
		])(
			'has a number that no longer fits as a wrong entry, which stops "%s"',
			async (_name, press) => {
				const { rerender } = open({ settings: fields });
				await enter(field('Gain'), '9');

				await rerender({ settings: [quieter, order, greeting] });
				expect(field('Gain')).toHaveValue('9');
				expect(field('Gain')).toHaveAttribute('aria-invalid', 'true');
				expect(errorOf(field('Gain'))).toBe('Enter a number from -12 to 6, in steps of 0.5.');
				field('Greeting').focus();
				await press();
				expect(onsave).not.toHaveBeenCalled();
				expect(onmakedefault).not.toHaveBeenCalled();
				expect(onclose).not.toHaveBeenCalled();
				expect(field('Gain')).toHaveFocus();

				await enter(field('Gain'), '6');
				expect(errorOf(field('Gain'))).toBe('');
				await expectSaved({ gain: 6 });
			}
		);

		it('has a text that is too long by now as a wrong entry, which the reset button takes away', async () => {
			const { rerender } = open({ settings: fields });
			await enter(field('Greeting'), 'Goodbye');

			await rerender({ settings: [gain, order, shorter] });
			expect(field('Greeting')).toHaveValue('Goodbye');
			expect(errorOf(field('Greeting'))).toBe('Use at most 5 characters.');

			await fireEvent.click(button('Reset to default: Greeting'));
			expect(field('Greeting')).toHaveValue('Hello');
			expect(errorOf(field('Greeting'))).toBe('');
			await expectSaved();
			expect(onclose).toHaveBeenCalledOnce();
		});

		it('asks in the list itself for another choice when the one of the user is gone', async () => {
			const { rerender } = open({ settings: fields });
			await fireEvent.change(list('Order'), { target: { value: 'artist' } });

			await rerender({ settings: [gain, withoutArtist, greeting] });
			await settled();
			expect(list('Order')).toHaveDisplayValue('Pick another one');
			expect(list('Order')).toHaveAttribute('aria-invalid', 'true');
			await save();
			expect(onsave).not.toHaveBeenCalled();
			expect(list('Order')).toHaveFocus();

			await fireEvent.change(list('Order'), { target: { value: 'album' } });
			expect(list('Order')).not.toHaveAttribute('aria-invalid');
			expect(within(list('Order')).getAllByRole('option')).toHaveLength(2);
			await expectSaved({ order: 'album' });
		});

		it('drops the change of a setting that is gone, and of one of another kind by now', async () => {
			const { rerender } = open({ settings: fields });
			await enter(field('Gain'), '9');
			await enter(field('Greeting'), 'Hi');
			await fireEvent.change(list('Order'), { target: { value: 'artist' } });
			const asSwitch: ShownSetting = {
				key: 'greeting',
				label: 'Greeting',
				value: false,
				own: false,
				fallback: false
			};

			await rerender({ settings: [order, asSwitch] });

			expect(switchOf('Greeting')).not.toBeChecked();
			await expectSaved({ order: 'artist' });
		});

		it('leaves the value of all windows alone after a reset of what every window had for itself', async () => {
			const { rerender } = open({ settings: [{ ...gain, value: 5, own: true }, order] });
			await fireEvent.click(button('Reset to default: Gain'));

			await rerender({ settings: [{ ...gain, shared: 'module', value: 5, fallback: 5 }, order] });

			expect(field('Gain')).toHaveValue('5');
			await expectSaved();
		});

		it('forgets a wrong entry in a field that is a list by now', async () => {
			const { rerender } = open({ settings: fields });
			await enter(field('Gain'), '99');

			await rerender({ settings: [{ ...order, key: 'gain', label: 'Gain' }, greeting] });

			await expectSaved();
			expect(onclose).toHaveBeenCalledOnce();
		});

		it('closes with Save when nothing is left of what the user changed', async () => {
			const { rerender } = open({ settings: fields });
			await enter(field('Gain'), '9');

			await rerender({ settings: [order, greeting] });

			await expectSaved();
			expect(onclose).toHaveBeenCalledOnce();
		});

		it('only gives the page of the module values that fit, and drops one that only the page shows', async () => {
			let onPage: PageSettings;
			const content = createRawSnippet<[PageSettings]>((pageSettings) => ({
				render: () => {
					onPage = pageSettings();
					return '<iframe title="page"></iframe>';
				}
			}));
			const onPageOnly = { ...greeting, onPage: true };
			const { rerender } = open({
				settings: [gain, onPageOnly],
				page: { height: 80, content }
			});
			await enter(field('Gain'), '9');
			onPage!.save('greeting', 'Goodbye');
			expect(onPage!.values).toEqual({ gain: 9, greeting: 'Goodbye' });

			await rerender({ settings: [quieter, { ...onPageOnly, maxLength: 5 }] });

			expect(onPage!.values).toEqual({ gain: 0, greeting: 'Hello' });
			await enter(field('Gain'), '6');
			await expectSaved({ gain: 6 });
		});
	});

	it('shows what the page of the module saves over a wrong entry, as that came last', async () => {
		let onPage: PageSettings;
		const content = createRawSnippet<[PageSettings]>((pageSettings) => ({
			render: () => {
				onPage = pageSettings();
				return '<iframe title="page"></iframe>';
			}
		}));
		open({ settings: fields, page: { height: 80, content } });
		await enter(field('Gain'), '99');

		onPage!.save('gain', 4);
		await settled();

		expect(field('Gain')).toHaveValue('4');
		expect(errorOf(field('Gain'))).toBe('');
	});

	it('keeps a place for every error under a field, so it moves nothing when one shows', async () => {
		open({ settings: fields });
		for (const [input, text, messages] of [
			[field('Gain'), '13', [numberError, groupedError.en]],
			[field('Greeting'), 'Good day!', [textError]]
		] as const) {
			const alert = within(rowOfControl(input)).getByRole('alert');
			const place = alert.parentElement as HTMLElement;
			const parts = Array.from(place.children);
			const hidden = parts.filter((part) => part !== alert);
			// The same words, not shown, hold the room at any width of the dialog.
			expect(place).toHaveClass('grid');
			expect(hidden.map((part) => part.textContent)).toEqual(messages);
			for (const part of hidden) {
				expect(part).toHaveClass('invisible');
				expect(part).toHaveAttribute('aria-hidden', 'true');
			}

			await enter(input, text);

			expect(within(rowOfControl(input)).getByRole('alert')).toBe(alert);
			expect(Array.from(place.children)).toEqual(parts);
		}
	});

	it.each([FOR_NEW, FOR_ALL])(
		'does nothing with "%s" while a field is wrong, and goes to it',
		async (choice) => {
			open({ settings: fields });
			await enter(field('Greeting'), 'Good day!');

			await useAsDefault(choice);

			expect(onmakedefault).not.toHaveBeenCalled();
			expect(onsave).not.toHaveBeenCalled();
			expect(field('Greeting')).toHaveFocus();
			expect(field('Greeting')).toHaveValue('Good day!');
			expect(errorOf(field('Greeting'))).toBe(textError);

			await enter(field('Greeting'), 'Hi');
			await useAsDefault(choice);

			expect(onsave).toHaveBeenCalledExactlyOnceWith({ greeting: 'Hi' });
			expect(onmakedefault).toHaveBeenCalledOnce();
		}
	);

	// A browser sends no change event for a text that is back to what the last one had.
	it('says again what is wrong with an entry typed back to the same text, when the field is left', async () => {
		open({ settings: fields });
		await enter(field('Gain'), '99');
		await fireEvent.input(field('Gain'), { target: { value: '999' } });
		await fireEvent.input(field('Gain'), { target: { value: '99' } });

		await fireEvent.blur(field('Gain'));

		expect(errorOf(field('Gain'))).toBe(numberError);
		expect(field('Gain')).toHaveAttribute('aria-invalid', 'true');
		await expectSaved();
		expect(onclose).not.toHaveBeenCalled();
	});

	it('writes numbers the way of the language, in the field and in the error', async () => {
		overwriteGetLocale(() => 'nl');
		open({ settings: [{ ...gain, value: -0.5 }] });
		expect(field('Gain')).toHaveValue('-0,5');

		await enter(field('Gain'), '0,25');

		expect(errorOf(field('Gain'))).toBe(
			'Vul een getal van -12 tot en met 12 in, in stappen van 0,5.'
		);
	});
});
