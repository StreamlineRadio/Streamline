import { isTextField } from './key-capture';

type Command = 'undo' | 'redo';

/** Ctrl+Z, Ctrl+Shift+Z and Ctrl+Y. */
function commandOf(event: KeyboardEvent): Command | undefined {
	if (!event.ctrlKey || event.altKey || event.metaKey) return undefined;
	const key = event.key.toLowerCase();
	if (key === 'z') return event.shiftKey ? 'redo' : 'undo';
	return key === 'y' && !event.shiftKey ? 'redo' : undefined;
}

/** Not `event.target`: for a field in the shadow tree of a web component that is the element around it. */
const fieldOf = (event: Event) => event.composedPath()[0];

const textOf = (field: EventTarget) =>
	field instanceof HTMLInputElement || field instanceof HTMLTextAreaElement ? field.value : '';

/** `document.hasFocus()` is also true while the focus is in a frame of the page. */
const isUserElsewhere = () =>
	!document.hasFocus() || document.activeElement instanceof HTMLIFrameElement;

/**
 * Lets Ctrl+Z take back what the user typed, cut or pasted in a text field, and Ctrl+Shift+Z or
 * Ctrl+Y bring it back. Only for WebKitGTK: it has the commands and no keys for them, and the other
 * webviews have both.
 *
 * WebKitGTK keeps one list of changes for all the fields of the window and of the modules in it. A
 * change that a page refuses goes to the other side of that list and does nothing to the text. So
 * the changes of other fields are refused until one of the field with the focus comes up. Every
 * page needs this, for the changes in its own fields.
 */
export function undoInTextFields(): void {
	if (!/linux/i.test(navigator.userAgent)) return;
	/** The text of each field after the last change by the user. With another text, the app has filled it since. */
	const texts = new WeakMap<EventTarget, string>();
	/** The fields of the changes that can come back, the last one taken back at the end. */
	let undone: EventTarget[] = [];
	/** The field that a change is asked for. Null refuses all of them, and undefined is for a command from the page itself. */
	let asked: EventTarget | null | undefined;
	let isDone = false;

	/** Runs the command once for `field`. False when the list has nothing more. */
	function run(command: Command, field: EventTarget | null): boolean {
		asked = field;
		const hasRun = document.execCommand(command);
		asked = undefined;
		return hasRun;
	}

	function undo(field: EventTarget) {
		const undoneBefore = undone;
		let refused = 0;
		isDone = false;
		while (!isDone && run('undo', field)) refused++;
		if (isDone) return;
		// Nothing of this field: the changes of the others go back in the list.
		while (refused-- > 0) run('redo', null);
		undone = undoneBefore;
	}

	function redo(field: EventTarget) {
		if (undone.at(-1) !== field) return;
		isDone = false;
		// It can be a change that was taken back in another page.
		if (run('redo', field) && !isDone) run('undo', null);
	}

	/** Takes everything from before out of reach. The webview would put parts of the old text in the new one. */
	function forgetWhenFilled(field: EventTarget) {
		if (!texts.has(field) || texts.get(field) === textOf(field)) return;
		while (run('undo', null));
		undone = [];
		texts.delete(field);
	}

	window.addEventListener(
		'beforeinput',
		(event) => {
			const field = fieldOf(event);
			if (event.inputType !== 'historyUndo' && event.inputType !== 'historyRedo') {
				forgetWhenFilled(field);
				undone = [];
				return;
			}
			if (asked === undefined ? isUserElsewhere() : field !== asked) {
				event.preventDefault();
				undone = [];
				return;
			}
			isDone = true;
			if (event.inputType === 'historyUndo') undone.push(field);
			else undone.pop();
		},
		{ capture: true }
	);
	window.addEventListener(
		'input',
		(event) => {
			// The button that empties a search field sends one too, without a type and a change to undo.
			if ((event as InputEvent).inputType) texts.set(fieldOf(event), textOf(fieldOf(event)));
		},
		{ capture: true }
	);
	window.addEventListener(
		'keydown',
		(event) => {
			const command = commandOf(event);
			const field = fieldOf(event);
			if (!command || !isTextField(field)) return;
			// After all listeners, as with the keys of the webview itself, so a page can keep the key.
			setTimeout(() => {
				if (event.defaultPrevented) return;
				forgetWhenFilled(field);
				if (command === 'undo') undo(field);
				else redo(field);
			});
		},
		{ capture: true }
	);
}
