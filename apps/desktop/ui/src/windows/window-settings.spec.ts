import { describe, expect, it } from 'vitest';
import { mergeSettings, shownSettings, type WindowSetting } from './window-settings';

const askBeforeRemoving: WindowSetting = {
	key: 'askBeforeRemoving',
	label: 'Ask before removing',
	value: true
};
const showTips: WindowSetting = { key: 'showTips', label: 'Show tips', value: false };
const snapWindows: WindowSetting = {
	shared: true,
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
			{ ...askBeforeRemoving, own: false },
			{ ...showTips, own: false }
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

		expect(fromModule).toEqual({ ...snapWindows, own: false });
		expect(chosen).toEqual({ ...snapWindows, value: true, own: false });
	});

	it('does not give a shared setting the default of its module', () => {
		const [shown] = shownSettings([snapWindows], saved({ defaults: '{"ui.snapWindows":true}' }));

		expect(shown.value).toBe(false);
	});

	it('keeps the order of the module, shared and window settings together', () => {
		const shown = shownSettings([snapWindows, askBeforeRemoving], saved());

		expect(shown.map(({ key }) => key)).toEqual(['ui.snapWindows', 'askBeforeRemoving']);
	});
});
