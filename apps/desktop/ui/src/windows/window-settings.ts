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

/** What the content of a module window can save. */
export interface WindowSaves {
	/** Merges the changes into the settings of this window, such as what it shows. */
	saveSettings(changes: Record<string, unknown>): Promise<void>;
	/** Saves a setting that all windows of a singleton share, as the settings dialog does. */
	saveSingletonSetting(key: SettingKey, value: boolean): Promise<void>;
}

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

/** The settings as they show, each with the value in `settingsJson` or else its own value. */
export function currentSettings(settingsJson: string, declared: WindowSettings): WindowSetting[] {
	return declared.settings.map((setting) => ({
		...setting,
		value: settingValue(settingsJson, setting)
	}));
}

/**
 * The saves of one set of settings that have not answered yet. Each save sends all the settings,
 * so they go one at a time, and each sends what the last answered save left on disk plus its own
 * change. A save that fails then never writes a change that an earlier one lost.
 */
export class SettingsSaves {
	#savedJson: string;
	#lastSave: Promise<unknown> = Promise.resolve();
	#changesInOrder: Record<string, unknown>[] = [];

	constructor(savedJson: string) {
		this.#savedJson = savedJson;
	}

	get idle() {
		return this.#changesInOrder.length === 0;
	}

	/**
	 * `shown` holds the settings the user sees. They change at once. A failed save shows the value
	 * on disk again, unless a save that waits has asked for another value of the same setting.
	 */
	save(
		changes: Record<string, unknown>,
		shown: { read: () => string; write: (settingsJson: string) => void },
		send: (settingsJson: string) => Promise<unknown>
	) {
		this.#changesInOrder.push(changes);
		shown.write(mergeSettings(shown.read(), changes));
		const save = this.#lastSave.then(() => this.#send(changes, shown, send));
		this.#lastSave = save.catch(() => {});
		return save;
	}

	async #send(
		changes: Record<string, unknown>,
		shown: { read: () => string; write: (settingsJson: string) => void },
		send: (settingsJson: string) => Promise<unknown>
	) {
		const settingsJson = mergeSettings(this.#savedJson, changes);
		try {
			await send(settingsJson);
			this.#savedJson = settingsJson;
		} catch (err) {
			const [, ...laterChanges] = this.#changesInOrder;
			const onDisk = parseSettings(this.#savedJson);
			const lost = Object.keys(changes).filter(
				(key) => !laterChanges.some((later) => key in later)
			);
			shown.write(
				mergeSettings(shown.read(), Object.fromEntries(lost.map((key) => [key, onDisk[key]])))
			);
			throw err;
		} finally {
			this.#changesInOrder.shift();
		}
	}
}
