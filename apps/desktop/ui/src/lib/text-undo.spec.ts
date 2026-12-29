import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { undoInTextFields } from './text-undo';

/** `text` at the end of a field. */
interface Change {
	field: HTMLInputElement;
	text: string;
}

/**
 * The list of changes of WebKitGTK, as measured with 2.52: one for all fields. A change that is
 * refused goes to the other side too, and typing leaves what was taken back where it is.
 */
let done: Change[] = [];
let takenBack: Change[] = [];

function change(field: HTMLInputElement, text: string, inputType: string) {
	const init = { inputType, bubbles: true, cancelable: true, composed: true };
	if (!field.dispatchEvent(new InputEvent('beforeinput', init))) return;
	field.value = text;
	field.dispatchEvent(new InputEvent('input', init));
}

function execCommand(command: string): boolean {
	const isUndo = command === 'undo';
	const last = (isUndo ? done : takenBack).pop();
	if (!last) return false;
	(isUndo ? takenBack : done).push(last);
	const { field, text } = last;
	if (!field.isConnected) return true;
	if (isUndo) change(field, field.value.slice(0, -text.length), 'historyUndo');
	else change(field, field.value + text, 'historyRedo');
	return true;
}

function type(field: HTMLInputElement, text: string) {
	field.focus();
	change(field, field.value + text, 'insertText');
	done.push({ field, text });
}

function addField(parent: ParentNode & Node = document.body): HTMLInputElement {
	const field = document.createElement('input');
	parent.appendChild(field);
	return field;
}

function press(target: EventTarget, key: string, modifiers: KeyboardEventInit = { ctrlKey: true }) {
	target.dispatchEvent(
		new KeyboardEvent('keydown', {
			key,
			bubbles: true,
			cancelable: true,
			composed: true,
			...modifiers
		})
	);
	vi.runAllTimers();
}

const undo = (field: EventTarget) => press(field, 'z');
const redo = (field: EventTarget) => press(field, 'Z', { ctrlKey: true, shiftKey: true });

const userAgent = vi.spyOn(navigator, 'userAgent', 'get');

beforeAll(() => {
	vi.useFakeTimers();
	document.execCommand = vi.fn(execCommand);
});

afterAll(() => {
	vi.useRealTimers();
	userAgent.mockRestore();
});

beforeEach(() => {
	done = [];
	takenBack = [];
	vi.mocked(document.execCommand).mockClear();
});

afterEach(() => {
	document.body.replaceChildren();
});

// Before the listeners of Linux are there, which stay on the window.
it.each([
	['Windows', 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/140.0 Edg/140.0'],
	['macOS', 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15']
])('leaves the keys to the webview on %s', (_, agent) => {
	userAgent.mockReturnValue(agent);
	undoInTextFields();
	const field = addField();
	type(field, 'one');

	undo(field);

	expect(document.execCommand).not.toHaveBeenCalled();
});

describe('undoInTextFields, on Linux', () => {
	beforeAll(() => {
		userAgent.mockReturnValue('Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15');
		undoInTextFields();
	});

	it('takes back what the user typed, and brings it back', () => {
		const field = addField();
		type(field, 'one');
		type(field, ' two');

		undo(field);
		expect(field).toHaveValue('one');
		undo(field);
		expect(field).toHaveValue('');
		redo(field);
		expect(field).toHaveValue('one');
		press(field, 'y');
		expect(field).toHaveValue('one two');
		redo(field);
		expect(field).toHaveValue('one two');
	});

	it.each([
		['Alt', 'z', { ctrlKey: true, altKey: true }],
		['the Super key', 'z', { ctrlKey: true, metaKey: true }],
		['no Ctrl', 'z', {}],
		['another letter', 'a', { ctrlKey: true }],
		['Shift and Y', 'Y', { ctrlKey: true, shiftKey: true }]
	])('does nothing with %s', (_, key, modifiers) => {
		const field = addField();
		type(field, 'one');

		press(field, key, modifiers);

		expect(document.execCommand).not.toHaveBeenCalled();
	});

	it('leaves the key to a page that takes it, also when its listener came later', () => {
		const field = addField();
		type(field, 'one');
		const take = (event: Event) => event.preventDefault();
		window.addEventListener('keydown', take);

		undo(field);

		window.removeEventListener('keydown', take);
		expect(field).toHaveValue('one');
	});

	it('leaves the key alone outside a text field', () => {
		const field = addField();
		type(field, 'one');

		undo(document.body);

		expect(document.execCommand).not.toHaveBeenCalled();
	});

	it('works in a field in the shadow tree of a web component', () => {
		const component = document.body.appendChild(document.createElement('div'));
		const field = addField(component.attachShadow({ mode: 'open' }));
		type(field, 'one');

		undo(field);

		expect(field).toHaveValue('');
	});

	it('passes over what was typed in another field later', () => {
		const [search, name] = [addField(), addField()];
		type(search, 'one');
		type(name, 'two');

		undo(search);

		expect(search).toHaveValue('');
		expect(name).toHaveValue('two');
		redo(search);
		expect(search).toHaveValue('one');
		// Its change is on the other side of the list without having been taken back.
		redo(name);
		expect(name).toHaveValue('two');
	});

	it('passes over a field that is gone', () => {
		const [search, name] = [addField(), addField()];
		type(search, 'one');
		type(name, 'two');
		name.remove();

		undo(search);

		expect(search).toHaveValue('');
	});

	it('leaves the other fields and their changes alone when this one has none left', () => {
		const [search, name] = [addField(), addField()];
		type(search, 'one');
		type(name, 'two');

		undo(name);
		undo(name);
		undo(name);

		expect(name).toHaveValue('');
		expect(search).toHaveValue('one');
		redo(name);
		expect(name).toHaveValue('two');
		undo(search);
		expect(search).toHaveValue('');
	});

	it('brings nothing back once something else is typed', () => {
		const field = addField();
		type(field, 'one');
		undo(field);
		type(field, 'two');

		redo(field);
		expect(field).toHaveValue('two');
		undo(field);
		redo(field);
		redo(field);
		expect(field).toHaveValue('two');
	});

	it('forgets what was typed before the app filled the field', () => {
		const field = addField();
		type(field, 'one');
		field.value = 'filled';

		undo(field);
		expect(field).toHaveValue('filled');
		redo(field);
		expect(field).toHaveValue('filled');

		type(field, ' two');
		field.value = 'filled again';
		type(field, ' three');
		undo(field);
		expect(field).toHaveValue('filled again');
		undo(field);
		expect(field).toHaveValue('filled again');
		redo(field);
		expect(field).toHaveValue('filled again three');
	});

	it('brings nothing back in a field that the app filled after it was taken back', () => {
		const field = addField();
		type(field, 'one');
		undo(field);
		field.value = 'filled';

		redo(field);

		expect(field).toHaveValue('filled');
	});

	it('forgets what was typed before the button of a search field emptied it', () => {
		const field = addField();
		type(field, 'one');
		type(field, ' two');
		field.value = '';
		field.dispatchEvent(new Event('input', { bubbles: true }));

		undo(field);
		expect(field).toHaveValue('');
		redo(field);
		expect(field).toHaveValue('');
	});

	describe('for a command that another page or the page itself gives', () => {
		it('refuses a change while the focus is not in this page', () => {
			const field = addField();
			type(field, 'one');
			const hasFocus = vi.spyOn(document, 'hasFocus').mockReturnValue(false);

			document.execCommand('undo');

			expect(field).toHaveValue('one');
			hasFocus.mockRestore();
			document.body.appendChild(document.createElement('iframe')).focus();
			document.execCommand('redo');
			document.execCommand('undo');
			expect(field).toHaveValue('one');
			// It was refused, not taken back, so there is nothing to bring back.
			field.focus();
			redo(field);
			expect(field).toHaveValue('one');
		});

		it('brings nothing back after another page has passed over a change of this one', () => {
			const field = addField();
			type(field, 'one');
			type(field, ' two');
			undo(field);
			vi.spyOn(document, 'hasFocus').mockReturnValueOnce(false);
			document.execCommand('undo');

			redo(field);

			expect(field).toHaveValue('one');
		});

		it('puts back what another page took back', () => {
			const field = addField();
			const otherPage = { field: document.createElement('input'), text: 'other' };
			type(field, 'one');
			undo(field);
			takenBack.push(otherPage);

			redo(field);

			expect(field).toHaveValue('');
			expect(takenBack.at(-1)).toBe(otherPage);
		});

		it('allows it while the user is in this page', () => {
			const field = addField();
			type(field, 'one');
			vi.spyOn(document, 'hasFocus').mockReturnValueOnce(true);

			document.execCommand('undo');

			expect(field).toHaveValue('');
			redo(field);
			expect(field).toHaveValue('one');
		});
	});
});
