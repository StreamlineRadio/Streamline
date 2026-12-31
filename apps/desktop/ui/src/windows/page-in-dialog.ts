/** What the page of a module in a dialog works with. */
export interface PageInDialog {
	/** Whether the page has something that the user would lose. */
	setUnsaved(unsaved: boolean): void;
	/** Whether there is no page to work in: it didn't load, or its module stopped. */
	setMissing(missing: boolean): void;
	/** Gives the page the keyboard, unless the user has put it elsewhere since the dialog opened. */
	focusPage(): void;
	/** Closes the dialog, or asks first, like its own close button. */
	close(): void;
}

/** The same, for a dialog that the module opened from its window. */
export interface PageOfDialog extends PageInDialog {
	/** What the module calls it, or nothing. */
	readonly title: string;
	/** What that window gave along. */
	readonly value: unknown;
	/** Closes the dialog at once, with this for that window. */
	answer(value: unknown): void;
}
