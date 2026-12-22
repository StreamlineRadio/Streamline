/** The inputs that take no text: Space and the F-keys are for the page there. */
const NON_TEXT_INPUT_TYPES = new Set([
	'button',
	'checkbox',
	'color',
	'file',
	'hidden',
	'image',
	'radio',
	'range',
	'reset',
	'submit'
]);

/** Space and F1 to F24. */
const CAPTURED_CODES = /^(Space|F([1-9]|1\d|2[0-4]))$/;

/** Whether the user types text into `element`, or into an element around it. */
export function isTextField(element: EventTarget | null): boolean {
	if (!(element instanceof HTMLElement)) return false;
	if (element instanceof HTMLInputElement) return !NON_TEXT_INPUT_TYPES.has(element.type);
	if (element instanceof HTMLTextAreaElement) return true;
	// Not `isContentEditable`, which jsdom lacks. The closest attribute is the one that counts.
	const editable = element.closest('[contenteditable]');
	return editable !== null && editable.getAttribute('contenteditable') !== 'false';
}

/** Space and the F-keys, without a modifier: Shift+F10 stays the key for a context menu. */
export function isCapturedKey(event: KeyboardEvent): boolean {
	const hasModifier = event.ctrlKey || event.altKey || event.shiftKey || event.metaKey;
	return !hasModifier && CAPTURED_CODES.test(event.code);
}

/** Ctrl+A, or Cmd+A on a Mac, which selects all the text of the page. */
export function isSelectAllKey(event: KeyboardEvent): boolean {
	return (
		(event.ctrlKey || event.metaKey) &&
		!event.shiftKey &&
		!event.altKey &&
		event.key.toLowerCase() === 'a'
	);
}

/**
 * Keeps Space, the F-keys and Ctrl or Cmd+A from the page, in this window, unless a text field has
 * the focus: the webview then does not reload on F5, a focused button does not press on Space and
 * the page does not select its text. The hotkeys of the app (HK) take the keys from here. Returns
 * the function that stops it.
 */
export function captureAppKeys(): () => void {
	const capture = (event: KeyboardEvent) => {
		if ((isCapturedKey(event) || isSelectAllKey(event)) && !isTextField(event.target)) {
			event.preventDefault();
		}
	};
	window.addEventListener('keydown', capture, { capture: true });
	return () => window.removeEventListener('keydown', capture, { capture: true });
}
