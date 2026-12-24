/** A message a module shows in its own window. The window decides how long it shows, where and how. */
export interface ModuleToast {
	kind: 'info' | 'success' | 'warning' | 'error';
	/** Finished text in the language of the user. It shows as text, never as HTML. */
	text: string;
	/**
	 * A problem that lasts as long as its cause does. It has no countdown, and goes when the function
	 * the call returns is called. Its X folds it into an icon in the title bar of the window instead,
	 * and a click on that icon shows it again.
	 */
	lasting?: boolean;
}

/** Shows the toast in the module's window, and returns the function that closes it. */
export type ShowToast = (toast: ModuleToast) => () => void;
