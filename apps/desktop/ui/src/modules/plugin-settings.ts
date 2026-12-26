import type {
	FormSetting_Serialize as FormSetting,
	SettingsForm_Serialize as SettingsForm
} from '../lib/bindings';
import { inLanguageOfApp } from '../lib/in-language';
import type { WindowSetting } from '../windows/window-settings';

/** The settings in the manifest of a plugin as the settings dialog takes them. */
export const pluginSettings = ({ settings }: SettingsForm): WindowSetting[] =>
	settings.map(windowSetting);

function windowSetting(setting: FormSetting): WindowSetting {
	const shown = {
		key: setting.key,
		label: inLanguageOfApp(setting.label),
		...(setting.shared && { shared: 'module' as const }),
		...(!setting.inForm && { onPage: true })
	};
	switch (setting.kind) {
		case 'switch':
			return { ...shown, kind: 'switch', value: setting.default };
		case 'number': {
			const { minimum, maximum, step, unit } = setting;
			const range = { minimum, maximum, step, ...(unit && { unit: inLanguageOfApp(unit) }) };
			return { ...shown, kind: 'number', value: setting.default, ...range };
		}
		case 'choice': {
			const choices = setting.choices.map(({ value, label }) => ({
				value,
				label: inLanguageOfApp(label)
			}));
			return { ...shown, kind: 'choice', value: setting.default, choices };
		}
		case 'text':
			return { ...shown, kind: 'text', value: setting.default, maxLength: setting.maxLength };
	}
}
