import { afterEach, describe, expect, it } from 'vitest';
import type { SettingsForm_Serialize as SettingsForm } from '../lib/bindings';
import { overwriteGetLocale } from '../paraglide/runtime.js';
import { pluginSettings } from './plugin-settings';

const form: SettingsForm = {
	name: { en: 'Notes' },
	isHeadless: false,
	pageHeight: 160,
	settings: [
		{
			key: 'titles',
			label: { en: 'Titles', nl: 'Titels' },
			shared: false,
			inForm: true,
			kind: 'switch',
			default: true
		},
		{
			key: 'fade',
			label: { en: 'Fade' },
			shared: true,
			inForm: true,
			kind: 'number',
			default: 3,
			minimum: 0,
			maximum: 10,
			step: 0.5,
			unit: { en: 'seconds', nl: 'seconden' }
		},
		{
			key: 'gain',
			label: { en: 'Gain' },
			shared: false,
			inForm: true,
			kind: 'number',
			default: 0,
			minimum: -12,
			maximum: 12,
			step: 1,
			unit: null
		},
		{
			key: 'color',
			label: { en: 'Color', nl: 'Kleur' },
			shared: false,
			inForm: false,
			kind: 'choice',
			default: 'red',
			choices: [{ value: 'red', label: { en: 'Red', nl: 'Rood' } }]
		},
		{
			key: 'greeting',
			label: { en: 'Greeting' },
			shared: false,
			inForm: true,
			kind: 'text',
			default: 'Hello',
			maxLength: 20
		}
	]
};

describe('pluginSettings', () => {
	afterEach(() => overwriteGetLocale(() => 'en'));

	it('gives every kind of setting to the dialog, with its standard value and in English', () => {
		expect(pluginSettings(form)).toEqual([
			{ key: 'titles', label: 'Titles', kind: 'switch', value: true },
			{
				shared: 'module',
				key: 'fade',
				label: 'Fade',
				kind: 'number',
				value: 3,
				minimum: 0,
				maximum: 10,
				step: 0.5,
				unit: 'seconds'
			},
			{ key: 'gain', label: 'Gain', kind: 'number', value: 0, minimum: -12, maximum: 12, step: 1 },
			{
				onPage: true,
				key: 'color',
				label: 'Color',
				kind: 'choice',
				value: 'red',
				choices: [{ value: 'red', label: 'Red' }]
			},
			{ key: 'greeting', label: 'Greeting', kind: 'text', value: 'Hello', maxLength: 20 }
		]);
	});

	it('has the texts in the language of the app, and in English where the plugin lacks it', () => {
		overwriteGetLocale(() => 'nl');

		const [titles, fade, , color] = pluginSettings(form);

		expect(titles.label).toBe('Titels');
		expect(fade).toMatchObject({ label: 'Fade', unit: 'seconden' });
		expect(color).toMatchObject({ label: 'Kleur', choices: [{ value: 'red', label: 'Rood' }] });
	});
});
