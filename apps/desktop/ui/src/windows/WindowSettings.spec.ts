import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { overwriteGetLocale } from '../paraglide/runtime.js';
import WindowSettings from './WindowSettings.svelte';
import type { PageSettings, SettingValue, ShownSetting } from './window-settings';

const settings = [
	{ key: 'askBeforeRemoving', label: 'Ask before removing', value: true, own: false },
	{ key: 'showTips', label: 'Show tips', value: false, own: false }
] satisfies ShownSetting[];
const sharedSetting: ShownSetting = {
	shared: 'app',
	key: 'ui.snapWindows',
	label: 'Snap windows',
	value: true,
	own: false
};
const withOwn = (...keys: string[]) =>
	settings.map((setting) => ({ ...setting, own: keys.includes(setting.key) }));

const onchange = vi.fn<(key: string, value: SettingValue) => Promise<void>>();
const onreset = vi.fn<(key: string) => Promise<void>>();
const onmakedefault = vi.fn<() => Promise<void>>();
const onuseforall = vi.fn<() => Promise<void>>();
const onclose = vi.fn();

function open(overrides: Partial<Parameters<typeof WindowSettings>[1]> = {}) {
	return render(WindowSettings, {
		windowTitle: 'Library: A',
		settings,
		onchange,
		onreset,
		onmakedefault,
		onuseforall,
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
const saveFailure = () => screen.getByRole('alert');
const saveFailureText = () => (saveFailure().textContent ?? '').trim();

describe('WindowSettings', () => {
	beforeEach(() => {
		onchange.mockReset();
		onchange.mockResolvedValue(undefined);
		onreset.mockReset();
		onreset.mockResolvedValue(undefined);
		onmakedefault.mockReset();
		onmakedefault.mockResolvedValue(undefined);
		onuseforall.mockReset();
		onuseforall.mockResolvedValue(undefined);
		onclose.mockReset();
	});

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

	describe('closing', () => {
		it('closes with the close button', async () => {
			open();

			await fireEvent.click(screen.getByRole('button', { name: 'Close' }));

			expect(onclose).toHaveBeenCalledOnce();
		});

		it('closes with Escape', async () => {
			open();

			await fireEvent.keyDown(window, { key: 'Escape' });

			expect(onclose).toHaveBeenCalledOnce();
		});
	});

	describe('changing a setting', () => {
		it('reports the setting and its new value', async () => {
			open();

			await fireEvent.click(switchOf('Show tips'));

			expect(onchange).toHaveBeenCalledExactlyOnceWith('showTips', true);
		});

		it('says nothing while the save works', async () => {
			open();

			await fireEvent.click(switchOf('Show tips'));

			expect(saveFailureText()).toBe('');
		});

		it('puts the switch back and says the setting could not be saved when the save fails', async () => {
			onchange.mockRejectedValue(new Error('no IPC'));
			vi.spyOn(console, 'warn').mockImplementation(() => {});
			open();

			await fireEvent.click(switchOf('Show tips'));

			await waitFor(() => expect(switchOf('Show tips')).not.toBeChecked());
			expect(saveFailure()).toHaveTextContent("Couldn't save the setting. Try again.");
			expect(saveFailure()).toHaveClass('select-text');
		});

		it('shows what the window says after two saves in a row fail, not what the setting was at a click', async () => {
			const failures: Array<(error: Error) => void> = [];
			onchange.mockImplementation(
				() => new Promise<void>((_resolve, reject) => failures.push(reject))
			);
			vi.spyOn(console, 'warn').mockImplementation(() => {});
			const showTips = (value: boolean) => ({ settings: [settings[0], { ...settings[1], value }] });
			const { rerender } = open();

			await fireEvent.click(switchOf('Show tips'));
			await rerender(showTips(true));
			await fireEvent.click(switchOf('Show tips'));
			await rerender(showTips(false));
			failures[0](new Error('no IPC'));
			failures[1](new Error('no IPC'));
			await new Promise((resolve) => setTimeout(resolve, 0));

			expect(switchOf('Show tips')).not.toBeChecked();
			expect(saveFailureText()).not.toBe('');
		});

		it('takes the message away again after a save that works', async () => {
			onchange.mockRejectedValueOnce(new Error('no IPC'));
			vi.spyOn(console, 'warn').mockImplementation(() => {});
			open();
			await fireEvent.click(switchOf('Show tips'));
			await waitFor(() => expect(saveFailureText()).not.toBe(''));

			await fireEvent.click(switchOf('Show tips'));

			await waitFor(() => expect(saveFailureText()).toBe(''));
			expect(switchOf('Show tips')).toBeChecked();
		});
	});

	describe('the value of a window of its own', () => {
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

		it('reports the setting when its reset button is clicked', async () => {
			open({ settings: withOwn('showTips') });

			await fireEvent.click(screen.getByRole('button', { name: 'Reset to default: Show tips' }));

			expect(onreset).toHaveBeenCalledExactlyOnceWith('showTips');
			expect(onchange).not.toHaveBeenCalled();
		});

		it('keeps the focus in the row after a reset, though the reset button goes', async () => {
			const { rerender } = open({ settings: withOwn('showTips') });
			const reset = screen.getByRole('button', { name: 'Reset to default: Show tips' });
			reset.focus();

			await fireEvent.click(reset);
			await rerender({ settings });

			expect(resetIn(rowOf('Show tips'))).not.toBeInTheDocument();
			expect(switchOf('Show tips')).toHaveFocus();
		});

		it('says the setting could not be saved when a reset fails', async () => {
			onreset.mockRejectedValue(new Error('no IPC'));
			vi.spyOn(console, 'warn').mockImplementation(() => {});
			open({ settings: withOwn('showTips') });

			await fireEvent.click(screen.getByRole('button', { name: 'Reset to default: Show tips' }));

			await waitFor(() =>
				expect(saveFailure()).toHaveTextContent("Couldn't save the setting. Try again.")
			);
		});
	});

	describe('making the values of this window the default', () => {
		it('has two buttons, and no apply buttons', () => {
			open();

			expect(screen.getByRole('button', { name: 'Make this the default' })).toBeInTheDocument();
			expect(screen.getByRole('button', { name: 'Use for all windows' })).toBeInTheDocument();
			expect(screen.queryByRole('button', { name: /apply/i })).not.toBeInTheDocument();
		});

		it('shows the two buttons also when the window has no value of its own, and with no other window', () => {
			open({ settings });

			expect(screen.getAllByRole('button', { name: /default|all windows/ })).toHaveLength(2);
		});

		it('makes the default with the first button, and does not use it for all windows', async () => {
			open({ settings: withOwn('showTips') });

			await fireEvent.click(screen.getByRole('button', { name: 'Make this the default' }));

			expect(onmakedefault).toHaveBeenCalledOnce();
			expect(onuseforall).not.toHaveBeenCalled();
		});

		it('uses the values for all windows with the second button', async () => {
			open({ settings: withOwn('showTips') });

			await fireEvent.click(screen.getByRole('button', { name: 'Use for all windows' }));

			expect(onuseforall).toHaveBeenCalledOnce();
			expect(onmakedefault).not.toHaveBeenCalled();
		});

		it.each(['Make this the default', 'Use for all windows'])(
			'says the setting could not be saved when %s fails, and leaves the switches alone',
			async (name) => {
				onmakedefault.mockRejectedValue(new Error('no IPC'));
				onuseforall.mockRejectedValue(new Error('no IPC'));
				vi.spyOn(console, 'warn').mockImplementation(() => {});
				open();

				await fireEvent.click(screen.getByRole('button', { name }));

				await waitFor(() =>
					expect(saveFailure()).toHaveTextContent("Couldn't save the setting. Try again.")
				);
				expect(switchOf('Ask before removing')).toBeChecked();
				expect(switchOf('Show tips')).not.toBeChecked();
			}
		);
	});

	describe('shared settings', () => {
		it('shows no mark, no reset button and neither of the two buttons when every setting is shared', () => {
			open({ settings: [sharedSetting] });

			expect(marksIn(rowOf('Snap windows'))).toHaveLength(0);
			expect(screen.queryByRole('button', { name: /^Reset to default/ })).not.toBeInTheDocument();
			expect(
				screen.queryByRole('button', { name: 'Make this the default' })
			).not.toBeInTheDocument();
			expect(screen.queryByRole('button', { name: 'Use for all windows' })).not.toBeInTheDocument();
		});

		it('keeps a shared setting out of the marks and the reset buttons next to settings of the window', () => {
			open({ settings: [sharedSetting, ...withOwn('showTips')] });

			expect(marksIn(rowOf('Snap windows'))).toHaveLength(0);
			expect(resetIn(rowOf('Snap windows'))).not.toBeInTheDocument();
			expect(resetIn(rowOf('Show tips'))).toBeInTheDocument();
			expect(screen.getByRole('button', { name: 'Make this the default' })).toBeInTheDocument();
		});

		it('saves a shared setting like any other', async () => {
			open({ settings: [sharedSetting] });

			await fireEvent.click(switchOf('Snap windows'));

			expect(onchange).toHaveBeenCalledExactlyOnceWith('ui.snapWindows', false);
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
			own: false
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
		const question = () => screen.queryByRole('dialog', { name: 'Not everything is saved' });
		const button = (name: string) => screen.getByRole('button', { name });
		const settled = () => new Promise((resolve) => setTimeout(resolve, 0));

		it('has the height that the module asked for, below the settings and above the message', () => {
			open({ page });

			const place = pageArea();
			expect(place).toHaveStyle({ height: '160px' });
			expect(place).toHaveClass('box-content', 'overflow-hidden');
			const { compareDocumentPosition } = Node.prototype;
			const isBefore = (first: Element, second: Element) =>
				Boolean(compareDocumentPosition.call(first, second) & Node.DOCUMENT_POSITION_FOLLOWING);
			expect(isBefore(rowOf('Show tips'), frame())).toBe(true);
			expect(isBefore(frame(), saveFailure())).toBe(true);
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
			expect(button('Make this the default')).toBeInTheDocument();
		});

		it('saves a setting for the page, and refuses what the setting does not take', async () => {
			open({ page, settings: [...settings, color] });

			await onPage.save('color', 'blue');
			expect(onchange).toHaveBeenCalledExactlyOnceWith('color', 'blue');

			for (const [key, value] of [
				['color', 'green'],
				['color', 7],
				['showTips', 'yes'],
				['constructor', true]
			] as const) {
				await expect(onPage.save(key, value)).rejects.toMatchObject({ kind: 'wrongPayload' });
			}
			expect(onchange).toHaveBeenCalledOnce();
		});

		it('says in the dialog too that the setting of the page is not saved', async () => {
			onchange.mockRejectedValue(new Error('no IPC'));
			vi.spyOn(console, 'warn').mockImplementation(() => {});
			open({ page, settings: [...settings, color] });

			await expect(onPage.save('color', 'blue')).rejects.toThrow('not saved');

			await waitFor(() => expect(saveFailureText()).not.toBe(''));
		});

		it.each([
			['Escape', () => fireEvent.keyDown(window, { key: 'Escape' })],
			['Escape in the page', () => onPage.close()],
			['the close button', () => fireEvent.click(button('Close'))]
		])(
			'asks before it closes with %s while the page has something unsaved',
			async (_how, close) => {
				open({ page });
				onPage.setUnsaved(true);

				await close();

				expect(onclose).not.toHaveBeenCalled();
				expect(question()).toHaveTextContent('Library: A');
				await waitFor(() => expect(button('Keep editing')).toHaveFocus());

				await fireEvent.click(button('Keep editing'));
				expect(question()).not.toBeInTheDocument();
				expect(onclose).not.toHaveBeenCalled();

				await fireEvent.keyDown(window, { key: 'Escape' });
				await fireEvent.click(button('Close anyway'));
				expect(onclose).toHaveBeenCalledOnce();
			}
		);

		it('keeps the dialog open with a second Escape, which answers the question', async () => {
			open({ page });
			onPage.setUnsaved(true);

			await fireEvent.keyDown(window, { key: 'Escape' });
			await fireEvent.keyDown(window, { key: 'Escape' });

			expect(question()).not.toBeInTheDocument();
			expect(onclose).not.toHaveBeenCalled();
		});

		it('closes at once when the page has saved everything', async () => {
			open({ page });
			onPage.setUnsaved(true);
			onPage.setUnsaved(false);

			await fireEvent.keyDown(window, { key: 'Escape' });

			expect(onclose).toHaveBeenCalledOnce();
		});

		it.each(['Make this the default', 'Use for all windows'])(
			'goes to the page instead of "%s" while that has something unsaved',
			async (name) => {
				open({ page });
				onPage.setUnsaved(true);

				await fireEvent.click(button(name));

				expect(onmakedefault).not.toHaveBeenCalled();
				expect(onuseforall).not.toHaveBeenCalled();
				expect(frame()).toHaveFocus();
			}
		);

		describe('and the keyboard', () => {
			const shiftTab = { key: 'Tab', shiftKey: true };
			const afterPage = () => pageArea().nextElementSibling!;

			it('goes on to the button after the page', async () => {
				open({ page });

				await fireEvent.focus(afterPage());

				expect(button('Make this the default')).toHaveFocus();
			});

			it('goes on to the start of the dialog when nothing comes after the page', async () => {
				open({ page, settings: [sharedSetting] });

				await fireEvent.focus(afterPage());

				expect(button('Close')).toHaveFocus();
			});

			// Only the browser can go back to the last control in the page, and it goes from the focus.
			it.each([
				['with Shift+Tab', shiftTab],
				['in WebKitGTK, which gives it no name', { ...shiftTab, key: 'Unidentified', code: 'Tab' }]
			])('goes back from right after the page %s', async (_name, key) => {
				open({ page });
				button('Make this the default').focus();

				expect(await fireEvent.keyDown(document.activeElement!, key)).toBe(true);

				expect(afterPage()).toHaveFocus();
			});

			it('goes back from right after the page at the start of the dialog when the page is its end', async () => {
				open({ page, settings: [sharedSetting] });
				button('Close').focus();

				expect(await fireEvent.keyDown(document.activeElement!, shiftTab)).toBe(true);

				expect(afterPage()).toHaveFocus();
			});

			it('leaves the other steps back to the browser', async () => {
				open({ page });
				for (const control of [button('Use for all windows'), switchOf('Show tips')]) {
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
				expect(onchange).toHaveBeenCalledExactlyOnceWith('color', 'blue');

				onPage.setMissing(false);
				await waitFor(() => expect(field()).not.toBeInTheDocument());
				expect(frame()).toBe(theFrame);
			});

			it('saves what is being typed there when the page comes after all', async () => {
				const greeting: ShownSetting = {
					key: 'greeting',
					label: 'Greeting',
					kind: 'text',
					value: 'Hello',
					maxLength: 20,
					onPage: true,
					own: false
				};
				open({ page, settings: [greeting] });
				onPage.setMissing(true);
				const typed = await screen.findByRole('textbox', { name: 'Greeting' });
				typed.focus();
				await fireEvent.input(typed, { target: { value: 'Hey' } });
				expect(onchange).not.toHaveBeenCalled();

				onPage.setMissing(false);

				await waitFor(() => expect(typed).not.toBeInTheDocument());
				expect(onchange).toHaveBeenCalledExactlyOnceWith('greeting', 'Hey');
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
				expect(onreset).toHaveBeenCalledExactlyOnceWith('color');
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

				await fireEvent.click(button('Make this the default'));
				expect(onmakedefault).toHaveBeenCalledOnce();
				await fireEvent.keyDown(window, { key: 'Escape' });
				expect(onclose).toHaveBeenCalledOnce();
			});
		});

		describe('that takes the focus', () => {
			const CLOSED = /kept taking the keyboard/;

			it('gives it back to the control that had it', async () => {
				open({ page });
				button('Use for all windows').focus();

				frame().focus();
				await settled();

				expect(button('Use for all windows')).toHaveFocus();
				expect(screen.queryByText(CLOSED)).not.toBeInTheDocument();
			});

			it('gives it back to the question whether to close', async () => {
				open({ page });
				onPage.setUnsaved(true);
				await fireEvent.click(button('Close'));
				await waitFor(() => expect(button('Keep editing')).toHaveFocus());

				frame().focus();
				await settled();

				expect(button('Keep editing')).toHaveFocus();
			});

			it('is closed when it goes on, with its settings in the form', async () => {
				open({ page, settings: [...settings, color] });
				button('Use for all windows').focus();
				const theFrame = frame();

				for (let time = 0; time < 6; time++) {
					theFrame.focus();
					await settled();
				}

				expect(screen.getByText(CLOSED)).toBeInTheDocument();
				expect(screen.queryByTitle('page')).not.toBeInTheDocument();
				expect(screen.getByRole('combobox', { name: 'Color' })).toBeInTheDocument();
				expect(button('Use for all windows')).toHaveFocus();
			});

			it('keeps it when a button of the dialog sent the user there', async () => {
				open({ page });
				onPage.setUnsaved(true);
				button('Use for all windows').focus();

				await fireEvent.click(button('Use for all windows'));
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
				button('Use for all windows').focus();
				frame().focus();
				await settled();
				expect(button('Use for all windows')).toHaveFocus();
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

		it('has the place for the message from the start, as one element that only gets its text', async () => {
			onchange.mockRejectedValue(new Error('no IPC'));
			vi.spyOn(console, 'warn').mockImplementation(() => {});
			open();
			const place = saveFailure();
			const before = Array.from(place.parentElement?.children ?? []);

			await fireEvent.click(switchOf('Show tips'));
			await waitFor(() => expect((place.textContent ?? '').trim()).not.toBe(''));

			expect(saveFailure()).toBe(place);
			expect(Array.from(place.parentElement?.children ?? [])).toEqual(before);
		});

		it('has room for the message on two lines, so a longer text does not push the buttons', () => {
			open();

			expect(saveFailure()).toHaveClass('min-h-8');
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

		it('lets the two buttons wrap in a small dialog, whatever the language says, and never grow or shrink with the values', async () => {
			const { rerender } = open();
			const buttons = screen.getByRole('button', { name: 'Make this the default' }).parentElement;

			expect(buttons).toHaveClass('flex-wrap');
			await rerender({ settings: withOwn('askBeforeRemoving', 'showTips') });

			expect(screen.getByRole('button', { name: 'Make this the default' }).parentElement).toBe(
				buttons
			);
			expect(screen.getByRole('button', { name: 'Make this the default' })).not.toBeDisabled();
			expect(screen.getByRole('button', { name: 'Use for all windows' })).not.toBeDisabled();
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
		own: false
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
		own: false
	};
	const greeting: ShownSetting = {
		kind: 'text',
		key: 'greeting',
		label: 'Greeting',
		value: 'Hello',
		maxLength: 8,
		own: false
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
		own: false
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

	beforeEach(() => {
		overwriteGetLocale(() => 'en');
		onchange.mockReset();
		onchange.mockResolvedValue(undefined);
		onreset.mockReset();
		onreset.mockResolvedValue(undefined);
		onmakedefault.mockReset();
		onmakedefault.mockResolvedValue(undefined);
		onuseforall.mockReset();
		onuseforall.mockResolvedValue(undefined);
	});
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

		expect(onchange).toHaveBeenCalledExactlyOnceWith('gain', value);
		expect(errorOf(field('Gain'))).toBe('');
	});

	it('writes a saved number back in its short form', async () => {
		open({ settings: fields });

		await enter(field('Gain'), '3,50');

		expect(field('Gain')).toHaveValue('3.5');
	});

	it('saves nothing for the number that is there already', async () => {
		open({ settings: fields });

		await enter(field('Gain'), '0,0');

		expect(onchange).not.toHaveBeenCalled();
		expect(field('Gain')).toHaveValue('0');
	});

	it.each(['13', '-12.5', '0.25', 'loud', '', '1e1', '1.000,5'])(
		'says what is wrong with %j at the field, and saves nothing',
		async (text) => {
			open({ settings: fields });

			await enter(field('Gain'), text);

			expect(errorOf(field('Gain'))).toBe(numberError);
			expect(field('Gain')).toHaveAttribute('aria-invalid', 'true');
			expect(field('Gain')).toHaveAccessibleDescription(`dB ${numberError}`);
			expect(field('Gain')).toHaveValue(text);
			expect(onchange).not.toHaveBeenCalled();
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
			expect(onchange).not.toHaveBeenCalled();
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

		expect(onchange).toHaveBeenCalledExactlyOnceWith('delay', value);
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

		expect(onchange).toHaveBeenCalledExactlyOnceWith('greeting', '');
	});

	it('says that a text is too long, and saves nothing', async () => {
		open({ settings: fields });

		await enter(field('Greeting'), 'Good day!');

		expect(errorOf(field('Greeting'))).toBe(textError);
		expect(field('Greeting')).toHaveAttribute('aria-invalid', 'true');
		expect(field('Greeting')).toHaveValue('Good day!');
		expect(onchange).not.toHaveBeenCalled();
	});

	it('does not cut off what is typed or pasted, which would lose it without a word', () => {
		open({ settings: fields });

		expect(field('Greeting')).not.toHaveAttribute('maxlength');
	});

	it('saves a choice at once', async () => {
		open({ settings: fields });

		await fireEvent.change(list('Order'), { target: { value: 'artist' } });

		expect(onchange).toHaveBeenCalledExactlyOnceWith('order', 'artist');
	});

	it('puts a field back and says it could not be saved when the save fails', async () => {
		onchange.mockRejectedValue(new Error('no IPC'));
		vi.spyOn(console, 'warn').mockImplementation(() => {});
		open({ settings: fields });

		await enter(field('Gain'), '3');
		await enter(field('Greeting'), 'Hi');
		await fireEvent.change(list('Order'), { target: { value: 'artist' } });

		await waitFor(() => expect(field('Gain')).toHaveValue('0'));
		expect(field('Greeting')).toHaveValue('Hello');
		expect(list('Order')).toHaveValue('title');
		expect(screen.getByText("Couldn't save the setting. Try again.")).toBeInTheDocument();
	});

	it('shows a value that changes while it is open, and drops an error for what was typed before', async () => {
		const { rerender } = open({ settings: fields });
		await enter(field('Gain'), '13');

		await rerender({
			settings: [
				{ ...gain, value: 6 },
				{ ...order, value: 'artist' },
				{ ...greeting, value: 'Hey' }
			]
		});

		expect(field('Gain')).toHaveValue('6');
		expect(errorOf(field('Gain'))).toBe('');
		expect(list('Order')).toHaveValue('artist');
		expect(field('Greeting')).toHaveValue('Hey');
	});

	it('keeps what is being typed when another setting changes', async () => {
		const { rerender } = open({ settings: fields });
		await fireEvent.input(field('Greeting'), { target: { value: 'Hey' } });

		await rerender({ settings: [{ ...gain, value: 6 }, { ...order }, { ...greeting }] });

		expect(field('Greeting')).toHaveValue('Hey');
	});

	// The field keeps the focus in the page then, and a browser sends no change event.
	it('saves what was typed when the user goes to another app', async () => {
		open({ settings: fields });
		field('Greeting').focus();
		await fireEvent.input(field('Greeting'), { target: { value: 'Hey' } });

		await fireEvent.blur(field('Greeting'));

		expect(field('Greeting')).toHaveFocus();
		expect(onchange).toHaveBeenCalledExactlyOnceWith('greeting', 'Hey');
	});

	it('saves what was typed when the dialog closes before the field is left', async () => {
		const { unmount } = open({ settings: fields });
		await fireEvent.input(field('Greeting'), { target: { value: 'Hey' } });

		unmount();

		expect(onchange).toHaveBeenCalledExactlyOnceWith('greeting', 'Hey');
	});

	it('saves nothing when the dialog closes on an entry that does not fit, or on nothing typed', async () => {
		const { unmount } = open({ settings: fields });
		await fireEvent.input(field('Gain'), { target: { value: '99' } });

		unmount();

		expect(onchange).not.toHaveBeenCalled();
	});

	it('saves once when the field is left and the dialog then closes', async () => {
		const { unmount } = open({ settings: fields });
		await enter(field('Greeting'), 'Hey');
		await fireEvent.blur(field('Greeting'));

		unmount();

		expect(onchange).toHaveBeenCalledExactlyOnceWith('greeting', 'Hey');
	});

	it('resets a field like a switch, shows the default and keeps the focus in its row', async () => {
		const owned = [{ ...gain, value: 6, own: true }, order, greeting];
		const { rerender } = open({ settings: owned });
		const reset = screen.getByRole('button', { name: 'Reset to default: Gain' });

		await fireEvent.click(reset);
		await rerender({ settings: fields });

		expect(onreset).toHaveBeenCalledExactlyOnceWith('gain');
		expect(field('Gain')).toHaveValue('0');
		expect(field('Gain')).toHaveFocus();
	});

	it('drops what was wrong when a reset makes the window follow an equal default', async () => {
		const { rerender } = open({ settings: [{ ...gain, own: true }] });
		await enter(field('Gain'), '99');

		await rerender({ settings: [gain] });

		expect(field('Gain')).toHaveValue('0');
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

	// The buttons take what the window has, which is not what a wrong entry shows.
	it.each([
		['Make this the default', onmakedefault],
		['Use for all windows', onuseforall]
	])('does nothing with "%s" while a field is wrong, and goes to it', async (name, action) => {
		open({ settings: fields });
		await enter(field('Greeting'), 'Good day!');
		field('Gain').focus();

		await fireEvent.click(screen.getByRole('button', { name }));

		expect(action).not.toHaveBeenCalled();
		expect(field('Greeting')).toHaveFocus();
		expect(field('Greeting')).toHaveValue('Good day!');
		expect(errorOf(field('Greeting'))).toBe(textError);

		await enter(field('Greeting'), 'Hi');
		await fireEvent.click(screen.getByRole('button', { name }));

		expect(action).toHaveBeenCalledOnce();
	});

	// A browser sends no change event for a text that is back to what the last one had.
	it('says again what is wrong with an entry typed back to the same text, when the field is left', async () => {
		open({ settings: fields });
		await enter(field('Gain'), '99');
		await fireEvent.input(field('Gain'), { target: { value: '999' } });
		await fireEvent.input(field('Gain'), { target: { value: '99' } });

		await fireEvent.blur(field('Gain'));

		expect(errorOf(field('Gain'))).toBe(numberError);
		expect(field('Gain')).toHaveAttribute('aria-invalid', 'true');
		await fireEvent.click(screen.getByRole('button', { name: 'Use for all windows' }));
		expect(onuseforall).not.toHaveBeenCalled();
		expect(onchange).not.toHaveBeenCalled();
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
