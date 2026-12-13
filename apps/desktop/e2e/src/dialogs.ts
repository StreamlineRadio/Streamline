import { isRecord, type DevInspect } from './dev-inspect.ts';
import type { Session } from './webdriver.ts';

export const DIALOGS = { instance: 'host', interface: 'streamline:dialogs@1', field: 'open' };

/** The ids of the dialogs the host has open. */
export const openDialogIds = async (inspect: DevInspect): Promise<number[]> => {
	const entries = await inspect.call<unknown[]>('store_dump');
	const dialogs = entries.find(
		(entry) =>
			isRecord(entry) &&
			entry.instance === DIALOGS.instance &&
			entry.interface === DIALOGS.interface
	);
	const open = isRecord(dialogs) && isRecord(dialogs.state) ? dialogs.state[DIALOGS.field] : [];
	return Array.isArray(open) ? open.filter(isRecord).map((dialog) => Number(dialog.id)) : [];
};

/** Whether the main window shows a dialog. */
export const windowShowsDialog = (ui: Session): Promise<boolean> =>
	ui.executeScript<boolean>('return document.querySelector("[role=dialog]") !== null');
