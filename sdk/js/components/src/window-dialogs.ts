import { getContext, setContext } from 'svelte';

/** Where the dialogs of one module window go. The app gives one to each window. */
export interface WindowDialogs {
	/**
	 * Moves the dialog to the front of all windows with the next update of the page, and blocks its
	 * own window. Returns what undoes both at once.
	 */
	open: (dialog: HTMLElement) => () => void;
	/** Whether the window has a dialog now. */
	isOpen: () => boolean;
	/** Whether the user works in the window or in its dialogs, so Escape and Tab are for the top one. */
	isInFocus: () => boolean;
}

export const WINDOW_DIALOGS = Symbol('window dialogs');

/** From here down, a `Modal` belongs to a window. Without it, a `Modal` covers and blocks the page. */
export const setWindowDialogs = (windowDialogs: WindowDialogs) =>
	setContext(WINDOW_DIALOGS, windowDialogs);

export const getWindowDialogs = () => getContext<WindowDialogs | undefined>(WINDOW_DIALOGS);
