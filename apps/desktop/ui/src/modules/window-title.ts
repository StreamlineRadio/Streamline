import type { ModuleInstance } from '../lib/bindings';
import { m } from '../paraglide/messages.js';
import { ENCODERS_MODULE_ID } from './encoders-host';
import { LOCAL_OUTPUT_MODULE_ID } from './LocalOutputWindow.svelte';

const MODULE_NAMES: Record<string, () => string> = {
	deck: m.module_deck,
	library: m.module_library,
	[LOCAL_OUTPUT_MODULE_ID]: m.module_local_output,
	[ENCODERS_MODULE_ID]: m.module_encoders
};

/**
 * What every place that shows a window shows for it: its title bar, its accessible name, a
 * dialog about it. A title the window was given is shown as it is. Without one, the window shows
 * the name of its module in the language of the app, so a layout made on a first start in one
 * language reads right in another.
 */
export function windowTitle({
	title,
	moduleId
}: Pick<ModuleInstance, 'title' | 'moduleId'>): string {
	return title || MODULE_NAMES[moduleId]?.() || moduleId;
}
