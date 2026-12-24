import type { ModuleInstance } from '../lib/bindings';
import { m } from '../paraglide/messages.js';
import { DECK_MODULE_ID } from './DeckWindow.svelte';
import { ENCODERS_MODULE_ID } from './encoders-host';
import { LIBRARY_MODULE_ID } from './LibraryWindow.svelte';
import { LOCAL_OUTPUT_MODULE_ID } from './LocalOutputWindow.svelte';

const MODULE_NAMES: Record<string, () => string> = {
	[DECK_MODULE_ID]: m.module_deck,
	[LIBRARY_MODULE_ID]: m.module_library,
	[LOCAL_OUTPUT_MODULE_ID]: m.module_local_output,
	[ENCODERS_MODULE_ID]: m.module_encoders
};

/**
 * What every place that shows a window shows for it: its title bar, its accessible name, a
 * dialog about it. The name of its module in the language of the app, followed by the title of
 * the window when it has one, such as "Deck: A". The name is not stored, so a layout made on a
 * first start in one language reads right in another.
 */
export function windowTitle({
	title,
	moduleId
}: Pick<ModuleInstance, 'title' | 'moduleId'>): string {
	const name = MODULE_NAMES[moduleId]?.() || moduleId;
	return title ? m.window_title({ name, title }) : name;
}
