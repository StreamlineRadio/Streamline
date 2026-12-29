import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { undoInTextFields } from './text-undo';

type Field = HTMLInputElement | HTMLTextAreaElement;

let now = 0;

function send(field: Element, inputType: string, type = 'input', init: InputEventInit = {}) {
	const event = new InputEvent(type, {
		inputType,
		bubbles: true,
		cancelable: type === 'beforeinput',
		composed: true,
		...init
	});
	Object.defineProperty(event, 'timeStamp', { value: now });
	return field.dispatchEvent(event);
}

/** Puts `text` in the place of the selection, as the webview does for the user. */
function edit(field: Field, text: string, inputType = 'insertText', init: InputEventInit = {}) {
	now += 10;
	field.focus();
	if (!send(field, inputType, 'beforeinput', init)) return;
	field.setRangeText(text, field.selectionStart!, field.selectionEnd!, 'end');
	send(field, inputType, 'input', init);
}

const type = (field: Field, text: string) => [...text].forEach((letter) => edit(field, letter));

function backspace(field: Field) {
	now += 10;
	const at = field.selectionStart!;
	send(field, 'deleteContentBackward', 'beforeinput');
	field.setRangeText('', at - 1, at, 'end');
	send(field, 'deleteContentBackward');
}

function add<K extends 'input' | 'textarea'>(tag: K, parent: ParentNode & Node = document.body) {
	return parent.appendChild(document.createElement(tag));
}

function press(target: EventTarget, key: string, init: KeyboardEventInit = { ctrlKey: true }) {
	target.dispatchEvent(
		new KeyboardEvent('keydown', {
			key,
			bubbles: true,
			cancelable: true,
			composed: true,
			...init
		})
	);
	vi.runAllTimers();
}

const undo = (field: EventTarget) => press(field, 'z');
const redo = (field: EventTarget) => press(field, 'Z', { ctrlKey: true, shiftKey: true });

/** What the field holds after each press, until nothing changes any more. */
function textsBack(field: Field): string[] {
	const texts = [field.value];
	do {
		undo(field);
		texts.push(field.value);
	} while (texts.at(-1) !== texts.at(-2) && texts.length < 200);
	return texts.slice(1, -1);
}

const userAgent = vi.spyOn(navigator, 'userAgent', 'get');

beforeAll(() => {
	vi.useFakeTimers();
});

afterAll(() => {
	vi.useRealTimers();
	userAgent.mockRestore();
});

afterEach(() => {
	document.body.replaceChildren();
});

// Before the listeners of Linux are there, which stay on the window.
it.each([
	['Windows', 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/140.0 Edg/140.0'],
	['macOS', 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15']
])('leaves Ctrl+Z to the webview on %s', (_, agent) => {
	userAgent.mockReturnValue(agent);
	undoInTextFields();
	const field = add('input');
	type(field, 'one');

	undo(field);

	expect(field).toHaveValue('one');
});

describe('undoInTextFields, on Linux', () => {
	let field: HTMLInputElement;

	beforeAll(() => {
		userAgent.mockReturnValue('Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15');
		undoInTextFields();
	});

	beforeEach(() => {
		field = add('input');
	});

	describe('the keys', () => {
		it.each([
			['Ctrl+Shift+Z', 'Z', { ctrlKey: true, shiftKey: true }],
			['Ctrl+Y', 'y', { ctrlKey: true }],
			['Ctrl+Shift and the Greek Z', 'Ζ', { ctrlKey: true, shiftKey: true, code: 'KeyZ' }]
		])('take back with Ctrl+Z and bring back with %s', (_, key, init) => {
			type(field, 'one');

			undo(field);
			expect(field).toHaveValue('');
			press(field, key, init);
			expect(field).toHaveValue('one');
		});

		it.each([
			['the Russian letter', 'я', 'KeyZ'],
			['the Greek letter', 'ζ', 'KeyZ'],
			['the Z of an AZERTY keyboard', 'z', 'KeyW'],
			['the Z of a QWERTZ keyboard', 'z', 'KeyY'],
			['Caps Lock on', 'Z', 'KeyZ']
		])('take back with %s', (_, key, code) => {
			type(field, 'one');

			press(field, key, { ctrlKey: true, code });

			expect(field).toHaveValue('');
		});

		it.each([
			['Alt too', 'z', { ctrlKey: true, altKey: true }],
			['the Super key too', 'z', { ctrlKey: true, metaKey: true }],
			['no Ctrl', 'z', {}],
			['another letter', 'a', { ctrlKey: true }],
			[
				'the Y of a QWERTZ keyboard, which has nothing to bring back',
				'y',
				{ ctrlKey: true, code: 'KeyZ' }
			],
			[
				'the semicolon at the place of the Z on a Dvorak keyboard',
				';',
				{ ctrlKey: true, code: 'KeyZ' }
			],
			['an IME that is still at work', 'z', { ctrlKey: true, isComposing: true }]
		])('do nothing with %s', (_, key, init) => {
			type(field, 'one');

			press(field, key, init);

			expect(field).toHaveValue('one');
		});

		it('stay with a page that takes them, also when its listener came later', () => {
			type(field, 'one');
			const take = (event: Event) => event.preventDefault();
			window.addEventListener('keydown', take);

			undo(field);

			window.removeEventListener('keydown', take);
			expect(field).toHaveValue('one');
		});
	});

	describe('the steps', () => {
		it('are one for typing in a row, and a new one after a pause', () => {
			type(field, 'one');
			now += 900;
			type(field, ' two');
			now += 1_000;
			type(field, ' three');

			expect(textsBack(field)).toEqual(['one two', '']);
		});

		it('are a new one after the caret has moved', () => {
			type(field, 'one');
			field.setSelectionRange(0, 0);
			type(field, 'two');

			expect(textsBack(field)).toEqual(['one', '']);
		});

		it('are a new one for typing over a selection', () => {
			type(field, 'one');
			field.select();
			type(field, 'two');

			expect(textsBack(field)).toEqual(['one', '']);
		});

		it('are a new one for typing over a selection that starts at the caret', () => {
			field.value = 'three';
			field.setSelectionRange(0, 0);
			type(field, 'one');
			field.setSelectionRange(3, 8);
			type(field, 's');

			expect(textsBack(field)).toEqual(['onethree', 'three']);
		});

		it('are a new one between typing and deleting', () => {
			type(field, 'one');
			backspace(field);
			backspace(field);
			type(field, 'ff');

			expect(textsBack(field)).toEqual(['o', 'one', '']);
		});

		it.each(['insertFromPaste', 'insertFromDrop', 'deleteByCut', 'insertReplacementText'])(
			'are one for each %s',
			(inputType) => {
				type(field, 'one');
				edit(field, 'x', inputType);
				edit(field, 'y', inputType);
				type(field, 'z');

				expect(textsBack(field)).toEqual(['onexy', 'onex', 'one', '']);
			}
		);

		it('are one for text that is dragged within the field', () => {
			type(field, 'one two');
			field.setSelectionRange(4, 7);

			// In the order of WebKitGTK, which sends `input` when the text is in its new place.
			send(field, 'deleteByDrag', 'beforeinput');
			field.setRangeText('', 4, 7, 'end');
			send(field, 'insertFromDrop', 'beforeinput');
			field.setRangeText('two ', 0, 0, 'select');
			send(field, 'deleteByDrag');
			send(field, 'insertFromDrop');

			undo(field);
			expect(field).toHaveValue('one two');
			expect([field.selectionStart, field.selectionEnd]).toEqual([4, 7]);
			undo(field);
			expect(field).toHaveValue('');
			redo(field);
			redo(field);
			expect(field).toHaveValue('two one ');
			redo(field);
			expect(field).toHaveValue('two one ');
		});

		it('are one in each field for text that is dragged from one to the other', () => {
			const other = add('input');
			type(field, 'one');
			type(other, 'two');
			field.select();
			send(field, 'deleteByDrag', 'beforeinput');
			field.value = '';
			send(other, 'insertFromDrop', 'beforeinput');
			other.value = 'twoone';
			send(field, 'deleteByDrag');
			send(other, 'insertFromDrop');
			field.value = 'filled';
			edit(field, 'three', 'insertFromDrop');

			expect(textsBack(field)).toEqual(['filled']);
			expect(textsBack(other)).toEqual(['two', '']);
		});

		it('are a new one after an undo, also right after it', () => {
			type(field, 'one');
			backspace(field);
			undo(field);
			type(field, 's');

			expect(textsBack(field)).toEqual(['one', '']);

			type(field, 'one');
			now += 1_000;
			type(field, ' two');
			undo(field);
			type(field, 's');
			expect(textsBack(field)).toEqual(['one', '']);
		});

		it('are not for a change that changes nothing', () => {
			type(field, 'one');
			edit(field, '', 'insertFromPaste');

			expect(textsBack(field)).toEqual(['']);
		});

		it('are one for each text of an IME, whatever the pauses', () => {
			const compose = (text: string, inputType: string) => {
				now += 5_000;
				send(field, inputType, 'beforeinput', { isComposing: true });
				field.setRangeText(text, 1, field.value.length, 'end');
				send(field, inputType, 'input', { isComposing: true });
			};
			const end = () =>
				field.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
			type(field, 'a');
			compose('に', 'insertCompositionText');
			compose('にほ', 'insertCompositionText');
			compose('日本', 'insertFromComposition');
			end();
			compose('日本ご', 'insertCompositionText');
			end();
			compose('日本ごx', 'insertCompositionText');
			compose('日本ご', 'deleteCompositionText');
			end();

			expect(textsBack(field)).toEqual(['a日本', 'a', '']);
		});

		it('are the last 100', () => {
			for (let count = 1; count <= 105; count++) edit(field, 'x', 'insertFromPaste');

			expect(textsBack(field)).toHaveLength(100);
			expect(field).toHaveValue('xxxxx');
		});

		it('are fewer when the texts are long, and at least one', () => {
			const area = add('textarea');
			const long = 'x'.repeat(200_000);
			for (let count = 1; count <= 3; count++) edit(area, long, 'insertFromPaste');
			// 0 + 200,000, 200,000 + 400,000 and 400,000 + 600,000 characters.
			expect(textsBack(area).map((text) => text.length)).toEqual([400_000]);

			edit(area, 'x'.repeat(2_000_000), 'insertFromPaste');
			expect(textsBack(area).map((text) => text.length)).toEqual([400_000]);
		});
	});

	it('puts the selection back', () => {
		type(field, 'one two');
		field.setSelectionRange(0, 3, 'backward');
		type(field, 'x');
		field.setSelectionRange(5, 5);

		undo(field);
		expect(field).toHaveValue('one two');
		expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([
			0,
			3,
			'backward'
		]);
		redo(field);
		expect(field).toHaveValue('x two');
		expect([field.selectionStart, field.selectionEnd]).toEqual([1, 1]);
	});

	it('brings nothing back once something else is typed', () => {
		type(field, 'one');
		undo(field);
		type(field, 'two');

		redo(field);

		expect(field).toHaveValue('two');
	});

	it('gives every field its own steps, whatever was typed in between', () => {
		const other = add('input');
		type(field, 'birch');
		type(other, 'x');
		field.select();
		type(field, 'yew');
		other.setSelectionRange(0, 0);
		type(other, 'y');

		undo(other);
		expect(other).toHaveValue('x');
		undo(other);
		expect(other).toHaveValue('');
		undo(field);
		expect(field).toHaveValue('birch');
		redo(field);
		expect(field).toHaveValue('yew');
		redo(field);
		expect(field).toHaveValue('yew');
		redo(other);
		expect(other).toHaveValue('x');
	});

	it('forgets the steps from before the app filled the field', () => {
		type(field, 'one');
		field.value = 'filled';

		undo(field);
		expect(field).toHaveValue('filled');

		type(field, ' two');
		expect(textsBack(field)).toEqual(['filled']);
		field.value = 'again';
		redo(field);
		expect(field).toHaveValue('again');
	});

	it('forgets them too when text of another program is dropped in what the app filled', () => {
		type(field, 'one');
		press(field, 'F2', {});
		field.value = 'filled';

		edit(field, 'two', 'insertFromDrop');

		expect(textsBack(field)).toEqual(['filled']);
	});

	it.each([
		['the page emptied it and says so', '', new Event('input', { bubbles: true })],
		['the page filled it and says so', 'two', new InputEvent('input', { bubbles: true })]
	])('forgets them too when %s', (_, text, event) => {
		type(field, 'one');
		press(field, 'F2', {});
		field.value = text;
		field.dispatchEvent(event);

		undo(field);

		expect(field).toHaveValue(text);
	});

	it('works in a text area, a number, a password and a field in a shadow tree', () => {
		const area = add('textarea');
		edit(area, 'a');
		edit(area, '\n', 'insertLineBreak');
		undo(area);
		expect(area).toHaveValue('');

		const number = add('input');
		number.type = 'number';
		send(number, 'insertText', 'beforeinput');
		number.value = '7';
		send(number, 'insertText');
		undo(number);
		expect(number.value).toBe('');
		redo(number);
		expect(number.value).toBe('7');

		field.type = 'password';
		type(field, 'hackme');
		undo(field);
		expect(field).toHaveValue('');
		expect(field.type).toBe('password');

		const component = document.body.appendChild(document.createElement('div'));
		const inside = add('input', component.attachShadow({ mode: 'open' }));
		type(inside, 'one');
		undo(inside);
		expect(inside).toHaveValue('');
	});

	it('leaves contenteditable and what takes no text alone', () => {
		const rich = document.body.appendChild(document.createElement('div'));
		rich.setAttribute('contenteditable', 'true');
		send(rich, 'insertText', 'beforeinput');
		rich.textContent = 'one';
		send(rich, 'insertText');
		const heard = vi.fn();
		rich.addEventListener('beforeinput', heard);

		undo(rich);
		undo(document.body);

		expect(rich).toHaveTextContent('one');
		expect(heard).not.toHaveBeenCalled();
	});

	describe('the page', () => {
		it('hears of it as of typing, also when it sets the value in its own way, as React does', () => {
			const heard: string[] = [];
			field.addEventListener('beforeinput', (event) => heard.push(`before ${event.inputType}`));
			field.addEventListener('input', (event) => heard.push((event as InputEvent).inputType));
			type(field, 'a');
			const setter = vi.fn();
			Object.defineProperty(field, 'value', {
				configurable: true,
				get: () =>
					Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.get!.call(field),
				set: setter
			});

			undo(field);
			redo(field);

			expect(heard).toEqual([
				'before insertText',
				'insertText',
				'before historyUndo',
				'historyUndo',
				'before historyRedo',
				'historyRedo'
			]);
			expect(setter).not.toHaveBeenCalled();
		});

		it('can refuse it, and the step stays', () => {
			type(field, 'one');
			field.addEventListener('beforeinput', (event) => event.preventDefault(), { once: true });

			undo(field);
			expect(field).toHaveValue('one');
			undo(field);
			expect(field).toHaveValue('');
		});

		it.each(['readOnly', 'disabled'] as const)('keeps a field that is %s as it is', (property) => {
			type(field, 'one');
			field[property] = true;

			undo(field);

			expect(field).toHaveValue('one');
		});

		it('gets the change when the user leaves the field or presses Enter, once', () => {
			const other = add('input');
			const changed = vi.fn();
			field.addEventListener('change', changed);
			type(field, 'one');
			undo(field);
			expect(changed).not.toHaveBeenCalled();

			// The window loses the focus: the user can go on with the text after that.
			field.dispatchEvent(new FocusEvent('blur'));
			expect(changed).not.toHaveBeenCalled();
			other.focus();
			expect(changed).toHaveBeenCalledTimes(1);

			field.focus();
			redo(field);
			press(field, 'Enter', {});
			expect(changed).toHaveBeenCalledTimes(2);
			other.focus();
			expect(changed).toHaveBeenCalledTimes(2);
		});

		it('gets the change too when the user typed after the undo and took that out again', () => {
			const changed = vi.fn();
			field.addEventListener('change', changed);
			type(field, 'one');
			undo(field);
			type(field, 'x');
			backspace(field);

			add('input').focus();

			expect(changed).toHaveBeenCalledTimes(1);
		});

		// The webview sends that one itself, for a text that isn't the one of the undo.
		it.each([
			['the user types after it', () => type(field, 'two')],
			['the app fills the field after it', () => (field.value = 'filled')]
		])('gets no change from here when %s', (_, action) => {
			const changed = vi.fn();
			field.addEventListener('change', changed);
			type(field, 'one');
			undo(field);

			action();
			press(field, 'Enter', {});
			add('input').focus();

			expect(changed).not.toHaveBeenCalled();
		});
	});
});
