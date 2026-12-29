import type { ModuleSwitch_Serialize } from '../lib/bindings';
import type { Size } from '../windows/geometry';
import { moduleName } from './window-title';

/** A module the user can add a window of. */
export interface AddableModule {
	id: string;
	name: string;
	/** Of a new window. */
	size: Size;
}

/** By name. A module that is off or hidden, or that has no window, is not among them. */
export function addableModules(modules: Record<string, ModuleSwitch_Serialize>): AddableModule[] {
	return Object.entries(modules)
		.flatMap(([id, { enabled, hidden, name, windowSize }]) =>
			enabled && !hidden && windowSize ? [{ id, name: moduleName(id, name), size: windowSize }] : []
		)
		.sort(
			(first, second) => first.name.localeCompare(second.name) || first.id.localeCompare(second.id)
		);
}
