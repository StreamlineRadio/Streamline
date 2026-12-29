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

/** The controls that a browser only operates with Space, so without it they need Enter. */
const SPACE_ONLY_INPUT_TYPES = new Set(['checkbox', 'radio']);

/** Whether the user types text into `element`, or into an element around it. */
export function isTextField(element: EventTarget | null): boolean {
	if (!(element instanceof HTMLElement)) return false;
	if (element instanceof HTMLInputElement) return !NON_TEXT_INPUT_TYPES.has(element.type);
	if (element instanceof HTMLTextAreaElement) return true;
	// Not `isContentEditable`, which jsdom lacks. The closest attribute is the one that counts.
	const editable = element.closest('[contenteditable]');
	return editable !== null && editable.getAttribute('contenteditable') !== 'false';
}

function hasModifier(event: KeyboardEvent): boolean {
	return event.ctrlKey || event.altKey || event.shiftKey || event.metaKey;
}

/** Space and the F-keys, without a modifier: Shift+F10 stays the key for a context menu. */
export function isCapturedKey(event: KeyboardEvent): boolean {
	return !hasModifier(event) && CAPTURED_CODES.test(event.code);
}

/** The letter of the key in lower case, or the one at its place on a keyboard with other letters, such as Greek. */
export function letterOf({ key, code }: KeyboardEvent): string {
	const isOtherLetter = /^\p{L}$/u.test(key) && !/\p{Script=Latin}/u.test(key);
	return (isOtherLetter ? code.replace(/^Key/, '') : key).toLowerCase();
}

/** Ctrl+A, or Cmd+A on a Mac, which selects all the text of the page. */
export function isSelectAllKey(event: KeyboardEvent): boolean {
	return (
		(event.ctrlKey || event.metaKey) && !event.shiftKey && !event.altKey && letterOf(event) === 'a'
	);
}

/**
 * The element the key was pressed on. Not `event.target`: for one in the shadow tree of a web
 * component that is the element around the tree.
 */
const pressedOn = (event: KeyboardEvent) => event.composedPath()[0];

/** Enter on a focused checkbox, switch or radio button clicks it, as Space does in a browser. */
function clickOnEnter(event: KeyboardEvent) {
	const target = pressedOn(event);
	if (event.key !== 'Enter' || hasModifier(event) || event.defaultPrevented) return;
	if (!(target instanceof HTMLInputElement) || !SPACE_ONLY_INPUT_TYPES.has(target.type)) return;
	// Also while the key is held, or Enter would submit the form around the control.
	event.preventDefault();
	if (!event.repeat) target.click();
}

/**
 * Keeps Space, the F-keys and Ctrl or Cmd+A from the page, in this window, unless a text field has
 * the focus: the webview then does not reload on F5, a focused button does not press on Space and
 * the page does not select its text. The hotkeys of the app (HK) take the keys from here. What only
 * Space would operate takes Enter instead. Returns the function that stops it.
 */
export function captureAppKeys(): () => void {
	const capture = (event: KeyboardEvent) => {
		if ((isCapturedKey(event) || isSelectAllKey(event)) && !isTextField(pressedOn(event))) {
			event.preventDefault();
		}
	};
	window.addEventListener('keydown', capture, { capture: true });
	// Not in the capture phase: a control that does something of its own with Enter comes first.
	window.addEventListener('keydown', clickOnEnter);
	return () => {
		window.removeEventListener('keydown', capture, { capture: true });
		window.removeEventListener('keydown', clickOnEnter);
	};
}
