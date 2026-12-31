import { writeFile } from 'node:fs/promises';
import path from 'node:path';
import type { RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { waitUntil } from './wait.ts';

/**
 * For the logic of a module. The app compiles one at a time, at the lowest priority, so next to the
 * apps of other tests that has taken more than 30 seconds.
 */
export const COMPILE_TIMEOUT_MS = 60_000;

const hasSettings = async (app: RunningApp, moduleId: string) => {
	const entries = await app.inspect.call<unknown[]>('store_dump');
	return entries.some(
		(entry) =>
			isRecord(entry) &&
			entry.interface === 'streamline:modules@1' &&
			isRecord(entry.state) &&
			isRecord(entry.state.settings) &&
			moduleId in entry.state.settings
	);
};

export const loadPackage = async (app: RunningApp, moduleId: string, packed: Buffer) => {
	const file = path.join(app.dataDir, `${moduleId}.slplugin`);
	await writeFile(file, packed);
	await app.inspect.call('load_module', { path: file });
};

/**
 * Loads a package of a module with settings, and waits until the app has them. It doesn't before
 * the logic is compiled, so until then there is no gear and no place in the menu.
 */
export const loadWithSettings = async (app: RunningApp, moduleId: string, packed: Buffer) => {
	await loadPackage(app, moduleId, packed);
	await waitUntil(
		`the logic of ${moduleId} to be compiled`,
		() => hasSettings(app, moduleId),
		COMPILE_TIMEOUT_MS
	);
};
