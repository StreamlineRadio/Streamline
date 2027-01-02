import type { ListedModule_Serialize } from '../lib/bindings';
import { m } from '../paraglide/messages.js';
import type { Size } from '../windows/geometry';
import { moduleName } from './window-title';

/** A module the user can add a window of. */
export interface AddableModule {
	id: string;
	/** What its windows are called. */
	name: string;
	/** Of a new window. */
	size: Size;
}

/**
 * By name. A module that is off or hidden, or that has no window, is not among them. When the windows of
 * two are called the same, a plugin has its own name behind that.
 */
export function addableModules(modules: Record<string, ListedModule_Serialize>): AddableModule[] {
	const withWindow = Object.entries(modules).flatMap(
		([id, { enabled, hidden, name, title, windowSize }]) =>
			enabled && !hidden && windowSize
				? [{ id, title: moduleName(id, title), plugin: moduleName(id, name), size: windowSize }]
				: []
	);
	return withWindow
		.map(({ id, title, plugin, size }) => {
			const isAlone = !withWindow.some((other) => other.id !== id && other.title === title);
			const name = isAlone || plugin === title ? title : m.module_of_plugin({ title, plugin });
			return { id, name, size };
		})
		.sort(
			(first, second) => first.name.localeCompare(second.name) || first.id.localeCompare(second.id)
		);
}
