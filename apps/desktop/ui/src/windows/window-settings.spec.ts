import { describe, expect, it } from 'vitest';
import {
	mergeSettings,
	shownSettings,
	takes,
	withChanges,
	type SettingChanges,
	type WindowSetting
} from './window-settings';

const askBeforeRemoving: WindowSetting = {
	key: 'askBeforeRemoving',
	label: 'Ask before removing',
	value: true
};
const showTips: WindowSetting = { key: 'showTips', label: 'Show tips', value: false };
const snapWindows: WindowSetting = {
	shared: 'app',
	key: 'ui.snapWindows',
	label: 'Snap windows',
	value: false
};

const saved = (overrides: Partial<Parameters<typeof shownSettings>[1]> = {}) => ({
	window: '{}',
	defaults: '{}',
	shared: '{}',
	...overrides
});

describe('mergeSettings', () => {
	it('adds a change and keeps everything else the window saved', () => {
		const merged = mergeSettings('{"folderId":"pop"}', { askBeforeRemoving: false });

		expect(JSON.parse(merged)).toEqual({ folderId: 'pop', askBeforeRemoving: false });
	});

	it('replaces the value of a setting that was saved before', () => {
		const merged = mergeSettings('{"askBeforeRemoving":true,"folderId":"pop"}', {
			askBeforeRemoving: false
		});

		expect(JSON.parse(merged)).toEqual({ askBeforeRemoving: false, folderId: 'pop' });
	});

	it('removes a key whose change is undefined, as when a failed save puts a setting back', () => {
		const merged = mergeSettings('{"askBeforeRemoving":false,"folderId":"pop"}', {
			askBeforeRemoving: undefined
		});

		expect(JSON.parse(merged)).toEqual({ folderId: 'pop' });
	});

	it('starts from an empty object when the saved text is not an object', () => {
		expect(JSON.parse(mergeSettings('not json', { askBeforeRemoving: false }))).toEqual({
			askBeforeRemoving: false
		});
		expect(JSON.parse(mergeSettings('[1]', { askBeforeRemoving: false }))).toEqual({
			askBeforeRemoving: false
		});
	});
});

describe('shownSettings', () => {
	it('shows the standard value of the module for a window that has no value of its own and no default', () => {
		expect(shownSettings([askBeforeRemoving, showTips], saved())).toEqual([
			{ ...askBeforeRemoving, own: false, fallback: true },
			{ ...showTips, own: false, fallback: false }
		]);
	});

	it('shows the default of the module over the standard value', () => {
		const shown = shownSettings(
			[askBeforeRemoving, showTips],
			saved({ defaults: '{"askBeforeRemoving":false}' })
		);

		expect(shown.map(({ value, own }) => ({ value, own }))).toEqual([
			{ value: false, own: false },
			{ value: false, own: false }
		]);
	});

	it('shows the value of the window over the default, and says the window has its own', () => {
		const shown = shownSettings(
			[askBeforeRemoving, showTips],
			saved({
				window: '{"askBeforeRemoving":true,"showTips":true}',
				defaults: '{"showTips":false}'
			})
		);

		expect(shown.map(({ value, own }) => ({ value, own }))).toEqual([
			{ value: true, own: true },
			{ value: true, own: true }
		]);
	});

	it('says what the window would show without a value of its own', () => {
		const shown = shownSettings(
			[askBeforeRemoving, showTips],
			saved({
				window: '{"askBeforeRemoving":false,"showTips":false}',
				defaults: '{"showTips":true}'
			})
		);

		expect(shown.map(({ value, fallback }) => ({ value, fallback }))).toEqual([
			{ value: false, fallback: true },
			{ value: false, fallback: true }
		]);
	});

	it('counts a value of the window that equals the default as its own', () => {
		const [shown] = shownSettings(
			[askBeforeRemoving],
			saved({ window: '{"askBeforeRemoving":true}', defaults: '{"askBeforeRemoving":true}' })
		);

		expect(shown).toMatchObject({ value: true, own: true });
	});

	it('ignores a saved value that is not an on/off value, or text that is not an object', () => {
		for (const broken of ['{"askBeforeRemoving":"no"}', 'not json', '[false]', 'null']) {
			const [shown] = shownSettings(
				[askBeforeRemoving],
				saved({ window: broken, defaults: broken })
			);

			expect(shown).toMatchObject({ value: true, own: false });
		}
	});

	it('keeps what the window saved besides settings, such as its open folder, out of the way', () => {
		const [shown] = shownSettings(
			[askBeforeRemoving],
			saved({ window: '{"folderId":"pop","askBeforeRemoving":false}' })
		);

		expect(shown).toMatchObject({ value: false, own: true });
	});

	it('shows a shared setting as what the user chose, else as the module gives it, and never as own', () => {
		const [fromModule] = shownSettings([snapWindows], saved());
		const [chosen] = shownSettings(
			[snapWindows],
			saved({ shared: '{"ui.snapWindows":true}', window: '{"ui.snapWindows":false}' })
		);

		expect(fromModule).toEqual({ ...snapWindows, own: false, fallback: false });
		expect(chosen).toEqual({ ...snapWindows, value: true, own: false, fallback: true });
	});

	it('does not give a shared setting the default of its module', () => {
		const [shown] = shownSettings([snapWindows], saved({ defaults: '{"ui.snapWindows":true}' }));

		expect(shown.value).toBe(false);
	});

	it('shows a setting that the windows of a module share as its default, and never as own', () => {
		const sorted: WindowSetting = { ...showTips, shared: 'module' };

		const [standard] = shownSettings([sorted], saved({ window: '{"showTips":true}' }));
		const [chosen] = shownSettings([sorted], saved({ defaults: '{"showTips":true}' }));

		expect(standard).toEqual({ ...sorted, value: false, own: false, fallback: false });
		expect(chosen).toEqual({ ...sorted, value: true, own: false, fallback: true });
	});

	it('keeps the order of the module, shared and window settings together', () => {
		const shown = shownSettings([snapWindows, askBeforeRemoving], saved());

		expect(shown.map(({ key }) => key)).toEqual(['ui.snapWindows', 'askBeforeRemoving']);
	});
});

describe('withChanges', () => {
	const shownWith = (changes: SettingChanges, window = '{}') =>
		withChanges(
			shownSettings(
				[snapWindows, askBeforeRemoving, showTips],
				saved({ window, defaults: '{"showTips":true}' })
			),
			changes
		).map(({ value, own }) => ({ value, own }));

	it('shows what the user changed, and everything else as it is saved', () => {
		expect(shownWith({ askBeforeRemoving: false })).toEqual([
			{ value: false, own: false },
			{ value: false, own: true },
			{ value: true, own: false }
		]);
	});

	it('shows the default for a setting that goes back to it', () => {
		expect(shownWith({ showTips: undefined }, '{"showTips":false}')[2]).toEqual({
			value: true,
			own: false
		});
	});

	it('never shows a shared setting as the own value of the window', () => {
		expect(shownWith({ 'ui.snapWindows': true })[0]).toEqual({ value: true, own: false });
	});
});

const volume: WindowSetting = {
	kind: 'number',
	key: 'volume',
	label: 'Volume',
	value: 0,
	minimum: -12,
	maximum: 12,
	step: 0.5
};
const wait: WindowSetting = {
	kind: 'number',
	key: 'wait',
	label: 'Wait',
	value: 0,
	minimum: 0,
	maximum: 1,
	step: 0.1
};
const order: WindowSetting = {
	kind: 'choice',
	key: 'order',
	label: 'Order',
	value: 'title',
	choices: [
		{ value: 'title', label: 'Title' },
		{ value: 'artist', label: 'Artist' }
	]
};
const greeting: WindowSetting = {
	kind: 'text',
	key: 'greeting',
	label: 'Greeting',
	value: 'Hi',
	maxLength: 5
};

describe('the stored value of a number, a choice or a text', () => {
	const stored = (setting: WindowSetting, value: unknown) =>
		JSON.stringify({ [setting.key]: value });

	it.each<[string, WindowSetting, unknown]>([
		['a number on a step', volume, -11.5],
		['a number at an end of the range', volume, 12],
		['a number on a step that binary fractions round', wait, 0.7],
		['another choice', order, 'artist'],
		['an empty text', greeting, ''],
		['a text of as many characters as may be, however long they are', greeting, '🎵🎵🎵🎵🎵']
	])('shows: %s', (_what, setting, value) => {
		const [shown] = shownSettings([setting], saved({ window: stored(setting, value) }));

		expect(shown).toMatchObject({ value, own: true });
	});

	it.each<[string, WindowSetting, unknown]>([
		['a number above the range', volume, 12.5],
		['a number below the range', volume, -13],
		['a number between two steps', volume, 0.25],
		['a number written as text', volume, '3'],
		['nothing where a number is', volume, null],
		['a choice that is gone', order, 'album'],
		['a switch value where a choice is', order, true],
		['a text that is too long', greeting, 'Hello!'],
		['a text of more than one line', greeting, 'a\nb'],
		['a number where a text is', greeting, 5]
	])('falls back to the default when it no longer fits: %s', (_what, setting, value) => {
		const [ofModule] = shownSettings([setting], saved({ window: stored(setting, value) }));
		const [standard] = shownSettings(
			[setting],
			saved({ window: stored(setting, value), defaults: stored(setting, value) })
		);

		expect(ofModule).toMatchObject({ value: setting.value, own: false });
		expect(standard).toMatchObject({ value: setting.value, own: false });
	});

	// A float holds about 15 digits, so a value seems further from its step the larger it is.
	it('takes every value on a step, whatever the size of the numbers', () => {
		const hundredths: WindowSetting = { ...volume, minimum: 0, maximum: 1e9, step: 0.01 };
		const millionths: WindowSetting = { ...volume, minimum: 0, maximum: 1e5, step: 0.000001 };
		const typed = (count: number, decimals: number) =>
			Number(
				`${Math.floor(count / 10 ** decimals)}.${String(count % 10 ** decimals).padStart(decimals, '0')}`
			);
		const counts = Array.from({ length: 100 }, (_, index) => (index + 1) * 997_654_321);

		expect(counts.filter((count) => !takes(hundredths, typed(count, 2)))).toEqual([]);
		expect(counts.filter((count) => !takes(millionths, typed(count, 6)))).toEqual([]);
		expect(takes(hundredths, 635339284.79)).toBe(true);
		expect(takes(millionths, 91034.074636)).toBe(true);
		expect(takes({ ...hundredths, minimum: -1e9 }, 0.05)).toBe(true);
	});

	it('takes nothing between two steps, however large they are', () => {
		const millions: WindowSetting = { ...volume, minimum: 0, maximum: 1e6, step: 1e6 };

		expect(takes(millions, 1)).toBe(false);
		expect(takes(millions, 999_999)).toBe(false);
		expect(takes(millions, 1e6)).toBe(true);
	});

	it('takes the default of the module, when that fits and the value of the window does not', () => {
		const [shown] = shownSettings(
			[volume],
			saved({ window: stored(volume, 99), defaults: stored(volume, 3) })
		);

		expect(shown).toMatchObject({ value: 3, own: false });
	});
});
