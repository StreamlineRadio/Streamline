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
	if (!Array.isArray(open)) return [];
	return open.map((dialog) => {
		if (!isRecord(dialog) || typeof dialog.id !== 'number') {
			throw new Error(`an open dialog has no id: ${JSON.stringify(dialog)}`);
		}
		return dialog.id;
	});
};

/** The selector of the dialogs of a module window, which are in front of all windows and not in it. */
export const dialogsOf = (windowId: string) => `[data-dialog-of="${windowId}"] [role="dialog"]`;

/**
 * Waits for two frames. The page places a dialog while it draws, so what reads or clicks a place in
 * one that has just opened, or after the app got another size, waits for this first.
 */
export const dialogsArePlaced = (ui: Session): Promise<null> =>
	ui.executeScript<null>(
		`return new Promise((resolve) =>
			requestAnimationFrame(() => requestAnimationFrame(() => resolve(null)))
		);`
	);

/** A press of the mouse, which takes the focus from a field first, as for a user. */
export const pressButtonIn = async (ui: Session, parent: string, name: string): Promise<void> => {
	const middle = await ui.executeScript<{ x: number; y: number }>(
		`const button = [...document.querySelectorAll(arguments[0] + ' :is(button, [role="menuitem"])')]
			.find((button) => button.textContent.trim() === arguments[1]);
		button.scrollIntoView({ block: 'nearest' });
		const { x, y, width, height } = button.getBoundingClientRect();
		return { x: x + width / 2, y: y + height / 2 };`,
		parent,
		name
	);
	await ui.clickAt(middle);
};

/** Of "Use as default" in the settings dialog of a window. */
export const FOR_NEW_WINDOWS = 'For new windows';
export const FOR_ALL_WINDOWS = 'For new and all open windows';

export const useAsDefault = async (ui: Session, dialog: string, choice: string): Promise<void> => {
	await pressButtonIn(ui, dialog, 'Use as default');
	await dialogsArePlaced(ui);
	await pressButtonIn(ui, '[role="menu"]', choice);
};

/** Whether the main window shows a dialog. */
export const windowShowsDialog = (ui: Session): Promise<boolean> =>
	ui.executeScript<boolean>('return document.querySelector("[role=dialog]") !== null');
