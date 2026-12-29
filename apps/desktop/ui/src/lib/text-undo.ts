import { isTextField, letterOf } from './key-capture';

type Field = HTMLInputElement | HTMLTextAreaElement;
type Command = 'historyUndo' | 'historyRedo';

/** A text and its selection, which is null for a type of field that has none, such as a number. */
interface Content {
	text: string;
	start: number | null;
	end: number | null;
	direction: 'forward' | 'backward' | 'none' | null;
}

interface Step {
	before: Content;
	after: Content;
}

interface History {
	steps: Step[];
	undone: Step[];
	/** What the field holds as long as only the user changes it. */
	text: string;
	/** What it held when the change that comes in started. */
	before?: Content;
	/** What the last change was and when, for the next one to go on with. */
	kind: string;
	time: number;
	/** The text is from the history, and for that the webview sends no `change`. */
	unsaved: boolean;
}

/** Of one field. The last step always stays, whatever its size. */
const MAX_STEPS = 100;
const MAX_CHARACTERS = 1_000_000;
/** Typing after a longer pause is a new step. */
const PAUSE_MS = 1_000;

const histories = new WeakMap<Field, History>();

/** Not `event.target`: for a field in the shadow tree of a web component that is the element around it. */
function fieldOf(event: Event): Field | undefined {
	const [target] = event.composedPath();
	const isField = target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement;
	return isField && isTextField(target) ? target : undefined;
}

function commandOf(event: KeyboardEvent): Command | undefined {
	if (!event.ctrlKey || event.altKey || event.metaKey || event.isComposing) return undefined;
	const letter = letterOf(event);
	if (letter === 'z') return event.shiftKey ? 'historyRedo' : 'historyUndo';
	return letter === 'y' && !event.shiftKey ? 'historyRedo' : undefined;
}

/** Changes of the same kind can be one step. One without a kind, such as a paste or a drop, never is. */
function kindOf({ inputType, isComposing }: InputEvent): string {
	if (isComposing || inputType.includes('Composition')) return 'composing';
	if (inputType === 'insertText' || inputType === 'insertLineBreak') return 'typing';
	return /^delete(?!By)/.test(inputType) ? 'deleting' : '';
}

const contentOf = (field: Field): Content => ({
	text: field.value,
	start: field.selectionStart,
	end: field.selectionEnd,
	direction: field.selectionDirection
});

/** A new one when the app or the module has filled the field: the steps are of an older text. */
function historyOf(field: Field): History {
	let history = histories.get(field);
	if (history?.text !== field.value) {
		history = { steps: [], undone: [], text: field.value, kind: '', time: 0, unsaved: false };
		histories.set(field, history);
	}
	return history;
}

const sizeOf = (steps: Step[]) =>
	steps.reduce((size, { before, after }) => size + before.text.length + after.text.length, 0);

function addChange(field: Field, event: InputEvent) {
	const history = histories.get(field);
	const before = history?.before;
	const after = contentOf(field);
	if (!history || !before || before.text === after.text) return;
	const { steps } = history;
	const last = steps.at(-1);
	const kind = kindOf(event);
	const goesOn =
		kind === 'composing' ||
		(event.timeStamp - history.time < PAUSE_MS &&
			before.start === last?.after.start &&
			before.end === last?.after.end);
	if (last && kind !== '' && kind === history.kind && goesOn) last.after = after;
	else steps.push({ before, after });
	while (steps.length > MAX_STEPS || (steps.length > 1 && sizeOf(steps) > MAX_CHARACTERS)) {
		steps.shift();
	}
	const time = event.timeStamp;
	Object.assign(history, { undone: [], text: after.text, kind, time, unsaved: false });
}

function run(command: Command, field: Field) {
	const history = historyOf(field);
	const [from, to] =
		command === 'historyUndo' ? [history.steps, history.undone] : [history.undone, history.steps];
	const step = from.at(-1);
	if (!step || field.readOnly || field.disabled) return;
	const init = { inputType: command, bubbles: true, composed: true };
	if (!field.dispatchEvent(new InputEvent('beforeinput', { ...init, cancelable: true }))) return;
	from.pop();
	to.push(step);
	const { text, start, end, direction } = command === 'historyUndo' ? step.before : step.after;
	// With the setter of the webview: React puts one of its own on the element, and misses this then.
	Reflect.set(Object.getPrototypeOf(field), 'value', text, field);
	if (start !== null) field.setSelectionRange(start, end, direction ?? undefined);
	Object.assign(history, { text: field.value, kind: '', unsaved: true });
	field.dispatchEvent(new InputEvent('input', init));
}

function sendChange(field: Field) {
	if (historyOf(field).unsaved) field.dispatchEvent(new Event('change', { bubbles: true }));
}

/**
 * Lets Ctrl+Z take back what the user typed, cut or pasted in a text field, and Ctrl+Shift+Z or
 * Ctrl+Y bring it back. Only for WebKitGTK, which has no keys for it. The list of changes that it
 * has itself is one for all the fields of the window, and can't take back the change of one field
 * when a later one was in another. So every field has steps of its own here, which go with it.
 */
export function undoInTextFields(): void {
	if (!/linux/i.test(navigator.userAgent)) return;
	const listen = <K extends keyof WindowEventMap>(
		type: K,
		listener: (field: Field, event: WindowEventMap[K]) => void
	) =>
		window.addEventListener(
			type,
			(event) => {
				const field = fieldOf(event);
				if (field) listener(field, event);
			},
			{ capture: true }
		);

	listen('beforeinput', (field) => {
		historyOf(field).before = contentOf(field);
	});
	listen('input', (field, event) => {
		// Without a type it is from the page, or from the button that empties a search field.
		const { inputType } = event as InputEvent;
		if (inputType && !inputType.startsWith('history')) addChange(field, event as InputEvent);
	});
	listen('compositionend', (field) => {
		const history = histories.get(field);
		if (!history) return;
		history.kind = '';
		const last = history.steps.at(-1);
		// The user stopped it halfway.
		if (last && last.before.text === last.after.text) history.steps.pop();
	});
	listen('keydown', (field, event) => {
		if (event.key === 'Enter' && field instanceof HTMLInputElement) sendChange(field);
		const command = commandOf(event);
		// After all listeners, as with the keys of the webview itself, so a page can keep the key.
		if (command) setTimeout(() => event.defaultPrevented || run(command, field));
	});
	listen('change', (field) => {
		historyOf(field).unsaved = false;
	});
	listen('blur', (field) => {
		// Still the active element: the window lost the focus, not the field.
		if (field !== document.activeElement) sendChange(field);
	});
}
