import type { SettingValue, SettingValues } from '@streamline/components';
import type { SettingKey } from '../lib/bindings';
import type { PageInDialog } from './page-in-dialog';

export type { SettingValue };

/**
 * What a setting takes, by its kind, with its standard value in `value`. A setting without a kind
 * is a switch.
 */
type Kind =
	| { kind?: 'switch'; value: boolean }
	| {
			kind: 'number';
			value: number;
			minimum: number;
			maximum: number;
			step: number;
			unit?: string;
	  }
	| { kind: 'choice'; value: string; choices: { value: string; label: string }[] }
	| { kind: 'text'; value: string; maxLength: number };

/**
 * A setting a module gives to its settings dialog. A setting has a default for the module and may
 * have a value of its own in each window, and `value` is the standard value, which the default
 * replaces once the user makes one. A shared setting has one value for all windows:
 *
 * - `module`: the default of the module is that value.
 * - `app`: the app keeps it under the keys of the app settings, and `value` is what is stored now.
 *   Those are all switches.
 */
export type WindowSetting =
	| { shared: 'app'; key: SettingKey; label: string; kind?: 'switch'; value: boolean }
	| ({
			shared?: 'module';
			key: string;
			label: string;
			/** The page of the module in the dialog shows it, and the dialog itself doesn't. */
			onPage?: boolean;
	  } & Kind);

/**
 * A setting as the dialog shows it. `own` is true when the window has a value of its own, and
 * `fallback` is what it shows without one.
 */
export type ShownSetting = WindowSetting & { own: boolean; fallback: SettingValue };

/** By the key of the setting. One that goes back to the default has `undefined`. */
export type SettingChanges = Readonly<Record<string, SettingValue | undefined>>;

/** What the page of a module in its settings dialog works with. */
export interface PageSettings extends PageInDialog {
	/** Of all settings of the module, also those that the dialog itself shows, with every change. */
	readonly values: SettingValues;
	/** The dialog keeps it until Save. Throws when there is no such setting, or it doesn't take the value. */
	save(key: string, value: unknown): void;
	/** What the dialog waits for after the user pressed Save, before it saves anything. */
	beforeSave(work: () => Promise<unknown>): void;
}

/** What the content of a module window can read and save. */
export interface WindowSaves {
	/** What this window shows for a setting of its module that is not shared: its own value, else the default of its module. */
	settingValue(key: string): SettingValue | undefined;
	/** Merges the changes into the settings of this window, such as what it shows. */
	saveSettings(changes: Record<string, unknown>): Promise<void>;
	/** Saves a setting that all windows of a module share, as the settings dialog does. */
	saveSingletonSetting(key: SettingKey, value: boolean): Promise<void>;
}

/**
 * Whether the value is the minimum plus a whole number of steps, as close as a float can tell, as
 * the host has it. A decimal such as 0.1 isn't exact in binary, and the error grows with the size
 * of the numbers. The host takes no step so small for its numbers that what is allowed for that
 * comes near half a step.
 */
function isOnStep(value: number, minimum: number, step: number) {
	const steps = (value - minimum) / step;
	const floatError = (4 * Number.EPSILON * Math.max(Math.abs(value), Math.abs(minimum))) / step;
	return Math.abs(steps - Math.round(steps)) <= floatError;
}

/**
 * Whether the setting takes the value. It counts for what the user enters, and for what was saved
 * before an update of the module changed what the setting takes.
 */
export function takes(setting: WindowSetting, value: unknown): value is SettingValue {
	switch (setting.kind) {
		case 'number':
			return (
				typeof value === 'number' &&
				value >= setting.minimum &&
				value <= setting.maximum &&
				isOnStep(value, setting.minimum, setting.step)
			);
		case 'choice':
			return setting.choices.some((choice) => choice.value === value);
		case 'text':
			// The maximum is in characters, not in the UTF-16 units of `length`.
			return (
				typeof value === 'string' && !/[\n\r]/.test(value) && [...value].length <= setting.maxLength
			);
		default:
			return typeof value === 'boolean';
	}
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

/** The value saved for the setting, or undefined when there is none the setting takes. */
export function savedValue(settingsJson: string, setting: WindowSetting): SettingValue | undefined {
	const value = parseSettings(settingsJson)[setting.key];
	return takes(setting, value) ? value : undefined;
}

/** A change to `undefined` removes the key. */
export function mergeSettings(settingsJson: string, changes: Record<string, unknown>): string {
	return JSON.stringify({ ...parseSettings(settingsJson), ...changes });
}

/**
 * The settings as the dialog shows them. One that the app keeps shows what the user chose in
 * `shared`, else its own value. Any other shows the default of its module in `defaults`, else its
 * standard value, and one that is not shared first the value the window has of its own in `window`.
 */
export function shownSettings(
	declared: WindowSetting[],
	saved: { window: string; defaults: string; shared: string }
): ShownSetting[] {
	return declared.map((setting) => {
		const own = setting.shared ? undefined : savedValue(saved.window, setting);
		const chosen = savedValue(setting.shared === 'app' ? saved.shared : saved.defaults, setting);
		const fallback = chosen ?? setting.value;
		return { ...setting, value: own ?? fallback, own: own !== undefined, fallback } as ShownSetting;
	});
}

/** The page of the module shows it, and the form doesn't. */
export const isOnPage = (setting: WindowSetting) =>
	setting.shared !== 'app' && setting.onPage === true;

/**
 * The changes that are still about one of the settings, which an update of the module can take away
 * or change. A value that no longer fits stays when the form can show it as a wrong entry.
 */
export function changesOf(settings: ShownSetting[], changes: SettingChanges): SettingChanges {
	return Object.fromEntries(
		Object.entries(changes).filter(([key, value]) => {
			const setting = settings.find((candidate) => candidate.key === key);
			if (!setting) return false;
			if (value === undefined) return !setting.shared;
			return takes(setting, value) || (!isOnPage(setting) && typeof value === typeof setting.value);
		})
	);
}

/** The settings as they will be once the changes are saved. */
export function withChanges(settings: ShownSetting[], changes: SettingChanges): ShownSetting[] {
	return settings.map((setting) => {
		if (!Object.hasOwn(changes, setting.key)) return setting;
		const value = changes[setting.key];
		const own = value !== undefined && !setting.shared;
		return { ...setting, value: value ?? setting.fallback, own } as ShownSetting;
	});
}

/** Waits for all of them, and then throws the first failure. */
export async function allSaved(saves: Promise<unknown>[]) {
	const failed = (await Promise.allSettled(saves)).find((save) => save.status === 'rejected');
	if (failed) throw failed.reason;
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
