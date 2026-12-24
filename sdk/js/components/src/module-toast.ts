/** A message a module shows in its own window. The window decides how long it shows, where and how. */
export interface ModuleToast {
	kind: 'info' | 'success' | 'warning' | 'error';
	/** Finished text in the language of the user. It shows as text, never as HTML. */
	text: string;
}

/** Shows the toast in the module's window, and returns the function that closes it. */
export type ShowToast = (toast: ModuleToast) => () => void;
