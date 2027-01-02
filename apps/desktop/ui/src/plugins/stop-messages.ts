import type { StopReason } from '../lib/bindings';
import { m } from '../paraglide/messages.js';

/** Why a module doesn't run. The interface and the other module are only in some of them. */
export const stopMessages: Record<
	StopReason,
	(names: { interface: string; module: string }) => string
> = {
	crashed: m.module_crashed,
	hung: m.module_hung,
	flooded: m.module_flooded,
	suspected: m.module_suspected,
	changed: m.module_changed,
	failed: m.module_load_failed,
	untested: m.module_untested,
	notInstalled: m.module_not_installed,
	interfaceMissing: m.module_interface_missing,
	interfaceClash: m.module_interface_clash,
	appTooOld: m.module_app_too_old
};

/** Loading it again is no use then. It starts by itself once this is over. */
const OF_OTHERS: StopReason[] = ['notInstalled', 'interfaceMissing', 'interfaceClash', 'appTooOld'];

export const canLoadAgain = (reason: StopReason) => !OF_OTHERS.includes(reason);
