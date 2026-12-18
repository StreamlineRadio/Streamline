import { describe, expect, it } from 'vitest';
import {
	currentSettings,
	mergeSettings,
	settingValue,
	type WindowSetting,
	type WindowSettings
} from './window-settings';

const askBeforeRemoving: WindowSetting = {
	key: 'askBeforeRemoving',
	label: 'Ask before removing',
	value: true
};

describe('settingValue', () => {
	it('reads the value the window saved', () => {
		expect(settingValue('{"askBeforeRemoving":false}', askBeforeRemoving)).toBe(false);
	});

	it('gives the standard value to a window that saved none', () => {
		expect(settingValue('{}', askBeforeRemoving)).toBe(true);
	});

	it('gives the standard value when the saved one is not an on/off value', () => {
		expect(settingValue('{"askBeforeRemoving":"no"}', askBeforeRemoving)).toBe(true);
	});

	it('gives the standard value when the saved text is not an object', () => {
		expect(settingValue('not json', askBeforeRemoving)).toBe(true);
		expect(settingValue('[false]', askBeforeRemoving)).toBe(true);
		expect(settingValue('null', askBeforeRemoving)).toBe(true);
	});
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

describe('currentSettings', () => {
	it('shows the value each setting has in the window, and the standard one for the rest', () => {
		const declared: WindowSettings = {
			singleton: false,
			settings: [askBeforeRemoving, { key: 'showTips', label: 'Show tips', value: false }]
		};

		expect(currentSettings('{"askBeforeRemoving":false}', declared)).toEqual([
			{ ...askBeforeRemoving, value: false },
			{ key: 'showTips', label: 'Show tips', value: false }
		]);
	});

	it('shows the value the module gives for a setting that the json has no value for, also for a singleton', () => {
		const declared: WindowSettings = {
			singleton: true,
			settings: [{ key: 'ui.snapWindows', label: 'Snap windows', value: false }]
		};

		expect(currentSettings('{}', declared)).toEqual(declared.settings);
	});

	it('shows what the user chose over the value the module gives for a singleton', () => {
		const declared: WindowSettings = {
			singleton: true,
			settings: [{ key: 'ui.snapWindows', label: 'Snap windows', value: false }]
		};

		expect(currentSettings('{"ui.snapWindows":true}', declared)).toEqual([
			{ key: 'ui.snapWindows', label: 'Snap windows', value: true }
		]);
	});
});
