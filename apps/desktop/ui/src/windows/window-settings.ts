import type { SettingKey } from '../lib/bindings';

/**
 * An on/off setting a module gives to the settings dialog of its windows. A shared setting is one
 * that all windows of the module share, which the app keeps under the keys of the app settings,
 * and `value` is what is stored now. Any other setting has a default for the module and may have
 * a value of its own in each window, and `value` is the standard value, which the default
 * replaces once the user makes one.
 */
export type WindowSetting =
	| { shared: true; key: SettingKey; label: string; value: boolean }
	| { shared?: false; key: string; label: string; value: boolean };

/** A setting as the dialog shows it. `own` is true when the window has a value of its own. */
export type ShownSetting = WindowSetting & { own: boolean };

/** What the content of a module window can read and save. */
export interface WindowSaves {
	/** What this window shows for a setting of its module that is not shared: its own value, else the default of its module. */
	settingValue(key: string): boolean | undefined;
	/** Merges the changes into the settings of this window, such as what it shows. */
	saveSettings(changes: Record<string, unknown>): Promise<void>;
	/** Saves a setting that all windows of a module share, as the settings dialog does. */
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

/** The on/off value saved under `key`, or undefined when there is none, or it is not on/off. */
export function savedBoolean(settingsJson: string, key: string): boolean | undefined {
	const value = parseSettings(settingsJson)[key];
	return typeof value === 'boolean' ? value : undefined;
}

/** A change to `undefined` removes the key. */
export function mergeSettings(settingsJson: string, changes: Record<string, unknown>): string {
	return JSON.stringify({ ...parseSettings(settingsJson), ...changes });
}

/**
 * The settings as the dialog shows them. A shared setting shows what the user chose in
 * `shared`, else its own value. Any other shows the value the window has of its own in `window`,
 * else the default of its module in `defaults`, else its standard value.
 */
export function shownSettings(
	declared: WindowSetting[],
	saved: { window: string; defaults: string; shared: string }
): ShownSetting[] {
	return declared.map((setting) => {
		if (setting.shared) {
			return {
				...setting,
				value: savedBoolean(saved.shared, setting.key) ?? setting.value,
				own: false
			};
		}
		const own = savedBoolean(saved.window, setting.key);
		return {
			...setting,
			value: own ?? savedBoolean(saved.defaults, setting.key) ?? setting.value,
			own: own !== undefined
		};
	});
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
