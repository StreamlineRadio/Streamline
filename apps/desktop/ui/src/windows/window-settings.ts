import type { SettingKey } from '../lib/bindings';

/**
 * An on/off setting a module gives to the settings dialog of its windows. For a singleton `value`
 * is what is stored now. For any other module it is the standard value, which a window that
 * saved none starts with.
 */
export interface WindowSetting<Key extends string = string> {
	key: Key;
	label: string;
	value: boolean;
}

/**
 * The settings of a module window. A singleton has one set for all its windows, stored by the
 * app under the keys of the app settings. Any other module saves its settings per window.
 */
export type WindowSettings =
	| { singleton: false; settings: WindowSetting[] }
	| { singleton: true; settings: WindowSetting<SettingKey>[] };

export function parseSettings(settingsJson: string): Record<string, unknown> {
	try {
		const settings: unknown = JSON.parse(settingsJson);
		return typeof settings === 'object' && settings !== null && !Array.isArray(settings)
			? (settings as Record<string, unknown>)
			: {};
	} catch {
		return {};
	}
}

export function settingValue(settingsJson: string, setting: WindowSetting): boolean {
	const saved = parseSettings(settingsJson)[setting.key];
	return typeof saved === 'boolean' ? saved : setting.value;
}

/** A change to `undefined` removes the key. */
export function mergeSettings(settingsJson: string, changes: Record<string, unknown>): string {
	return JSON.stringify({ ...parseSettings(settingsJson), ...changes });
}

export function currentSettings(settingsJson: string, declared: WindowSettings): WindowSetting[] {
	return declared.singleton
		? declared.settings
		: declared.settings.map((setting) => ({
				...setting,
				value: settingValue(settingsJson, setting)
			}));
}
