import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { captureAppKeys, isCapturedKey, isSelectAllKey, isTextField } from './key-capture';

/** Whether the app took the key: dispatching returns false when something prevented the default. */
function pressKey(
	target: EventTarget,
	code: string,
	modifiers: KeyboardEventInit = {},
	type = 'keydown'
): boolean {
	return !target.dispatchEvent(
		new KeyboardEvent(type, { code, bubbles: true, cancelable: true, ...modifiers })
	);
}

const focused = (markup: string): HTMLElement => {
	document.body.insertAdjacentHTML('beforeend', markup);
	const element = document.body.lastElementChild as HTMLElement;
	element.focus();
	return element;
};

/**
 * The element inside the shadow root of a web component, as a plugin may build its page. A real key
 * event leaves a shadow root (`composed`), and on the way out names only the outer element.
 */
const focusedInShadowRoot = (markup: string): HTMLElement => {
	const component = document.body.appendChild(document.createElement('div'));
	const shadowRoot = component.attachShadow({ mode: 'open' });
	shadowRoot.innerHTML = markup;
	const element = shadowRoot.firstElementChild as HTMLElement;
	element.focus();
	return element;
};

describe('isCapturedKey', () => {
	it.each(['F1', 'F5', 'F9', 'F10', 'F12', 'F13', 'F24'])('takes %s', (code) => {
		expect(isCapturedKey(new KeyboardEvent('keydown', { code }))).toBe(true);
	});

	it('takes Space', () => {
		expect(isCapturedKey(new KeyboardEvent('keydown', { code: 'Space' }))).toBe(true);
	});

	it.each(['F0', 'F25', 'F100', 'KeyF', 'Enter', 'Escape', 'ArrowUp', 'Tab', 'KeyA', 'Digit1'])(
		'leaves %s alone',
		(code) => {
			expect(isCapturedKey(new KeyboardEvent('keydown', { code }))).toBe(false);
		}
	);

	it.each([
		['Ctrl', { ctrlKey: true }],
		['Alt', { altKey: true }],
		['Shift', { shiftKey: true }],
		['Meta', { metaKey: true }]
	])('leaves a key alone while %s is held', (_name, modifiers) => {
		expect(isCapturedKey(new KeyboardEvent('keydown', { code: 'F5', ...modifiers }))).toBe(false);
		expect(isCapturedKey(new KeyboardEvent('keydown', { code: 'Space', ...modifiers }))).toBe(
			false
		);
	});
});

describe('isSelectAllKey', () => {
	it.each([
		['Ctrl+A', { key: 'a', ctrlKey: true }],
		['Ctrl+A with Caps Lock on', { key: 'A', ctrlKey: true }],
		['Cmd+A', { key: 'a', metaKey: true }],
		['Ctrl+A on a Russian keyboard', { key: 'ф', code: 'KeyA', ctrlKey: true }],
		['Ctrl+A on an AZERTY keyboard', { key: 'a', code: 'KeyQ', ctrlKey: true }]
	])('takes %s', (_name, init) => {
		expect(isSelectAllKey(new KeyboardEvent('keydown', init))).toBe(true);
	});

	it.each([
		['A alone', { key: 'a' }],
		['Ctrl+Z', { key: 'z', ctrlKey: true }],
		['Ctrl+Shift+A', { key: 'A', ctrlKey: true, shiftKey: true }],
		['Ctrl+Alt+A', { key: 'a', ctrlKey: true, altKey: true }],
		['Alt+A', { key: 'a', altKey: true }],
		['Ctrl+Q on an AZERTY keyboard', { key: 'q', code: 'KeyA', ctrlKey: true }]
	])('leaves %s alone', (_name, init) => {
		expect(isSelectAllKey(new KeyboardEvent('keydown', init))).toBe(false);
	});
});

describe('isTextField', () => {
	afterEach(() => {
		document.body.innerHTML = '';
	});

	it.each(['text', 'search', 'email', 'url', 'tel', 'password', 'number', 'date', 'time'])(
		'is true for an input of type %s',
		(type) => {
			expect(isTextField(focused(`<input type="${type}" />`))).toBe(true);
		}
	);

	it('is true for an input without a type', () => {
		expect(isTextField(focused('<input />'))).toBe(true);
	});

	it('is true for a textarea', () => {
		expect(isTextField(focused('<textarea></textarea>'))).toBe(true);
	});

	it('is true for an element the user can edit', () => {
		expect(isTextField(focused('<div contenteditable="true" tabindex="0"></div>'))).toBe(true);
	});

	it('is true inside an element the user can edit', () => {
		const editable = focused('<div contenteditable="true"><span id="inner">a</span></div>');

		expect(isTextField(editable.querySelector('#inner'))).toBe(true);
	});

	it('is false for a contenteditable that is switched off', () => {
		expect(isTextField(focused('<div contenteditable="false" tabindex="0"></div>'))).toBe(false);
	});

	it.each(['checkbox', 'radio', 'range', 'button', 'submit', 'reset', 'file', 'color', 'image'])(
		'is false for an input of type %s',
		(type) => {
			expect(isTextField(focused(`<input type="${type}" />`))).toBe(false);
		}
	);

	it('is false for a select, a button and a link', () => {
		expect(isTextField(focused('<select><option>a</option></select>'))).toBe(false);
		expect(isTextField(focused('<button type="button">a</button>'))).toBe(false);
		expect(isTextField(focused('<a href="#a">a</a>'))).toBe(false);
	});

	it('is false for the page itself and for no element', () => {
		expect(isTextField(document.body)).toBe(false);
		expect(isTextField(window)).toBe(false);
		expect(isTextField(null)).toBe(false);
	});
});

describe('captureAppKeys', () => {
	let stopCapturing: () => void;

	beforeEach(() => {
		stopCapturing = captureAppKeys();
	});

	afterEach(() => {
		stopCapturing();
		document.body.innerHTML = '';
	});

	it.each(['F1', 'F2', 'F3', 'F4', 'F5', 'F11', 'F12', 'F13', 'F24'])(
		'takes %s from the page',
		(code) => {
			expect(pressKey(document.body, code)).toBe(true);
		}
	);

	it('takes Space from the page', () => {
		expect(pressKey(document.body, 'Space')).toBe(true);
	});

	it('takes the keys while the focus is on something that is not a text field', () => {
		for (const markup of [
			'<button type="button">Play</button>',
			'<input type="checkbox" role="switch" />',
			'<input type="range" />',
			'<select><option>a</option></select>',
			'<a href="#a">a</a>',
			'<div role="menuitem" tabindex="-1">a</div>'
		]) {
			const element = focused(markup);

			expect(pressKey(element, 'Space'), `Space on ${markup}`).toBe(true);
			expect(pressKey(element, 'F5'), `F5 on ${markup}`).toBe(true);
		}
	});

	it('leaves Space and Ctrl+A to a text field in a web component', () => {
		const field = focusedInShadowRoot('<input type="text" />');

		expect(pressKey(field, 'Space', { composed: true })).toBe(false);
		expect(pressKey(field, 'KeyA', { key: 'a', ctrlKey: true, composed: true })).toBe(false);
	});

	it('takes Ctrl+A and Cmd+A from the page, so the page selects no text', () => {
		const button = focused('<button type="button">Play</button>');

		expect(pressKey(document.body, 'KeyA', { key: 'a', ctrlKey: true })).toBe(true);
		expect(pressKey(document.body, 'KeyA', { key: 'a', metaKey: true })).toBe(true);
		expect(pressKey(button, 'KeyA', { key: 'a', ctrlKey: true })).toBe(true);
	});

	it.each([
		['an input', '<input type="text" />'],
		['a search input', '<input type="search" />'],
		['a textarea', '<textarea></textarea>'],
		['an editable element', '<div contenteditable="true" tabindex="0"></div>']
	])('leaves Ctrl+A and Cmd+A to select the text of %s', (_name, markup) => {
		const field = focused(markup);

		expect(pressKey(field, 'KeyA', { key: 'a', ctrlKey: true })).toBe(false);
		expect(pressKey(field, 'KeyA', { key: 'a', metaKey: true })).toBe(false);
	});

	it('leaves the other keys with Ctrl held to the page', () => {
		expect(pressKey(document.body, 'KeyZ', { key: 'z', ctrlKey: true })).toBe(false);
		expect(pressKey(document.body, 'KeyA', { key: 'A', ctrlKey: true, shiftKey: true })).toBe(
			false
		);
	});

	it('takes the keys again while the key is held down', () => {
		expect(pressKey(document.body, 'Space', { repeat: true })).toBe(true);
	});

	it.each([
		['an input', '<input type="text" />'],
		['a search input', '<input type="search" />'],
		['a textarea', '<textarea></textarea>'],
		['an editable element', '<div contenteditable="true" tabindex="0"></div>']
	])('leaves Space and the F-keys to %s', (_name, markup) => {
		const field = focused(markup);

		expect(pressKey(field, 'Space')).toBe(false);
		expect(pressKey(field, 'F1')).toBe(false);
		expect(pressKey(field, 'F5')).toBe(false);
		expect(pressKey(field, 'F24')).toBe(false);
	});

	it('leaves the keys to the field of a key pressed inside an element the user can edit', () => {
		const editable = focused('<div contenteditable="true"><b id="inner">a</b></div>');

		expect(pressKey(editable.querySelector('#inner')!, 'Space')).toBe(false);
	});

	it('takes the keys again once the focus has left the text field', () => {
		const field = focused('<input type="text" />');
		const button = focused('<button type="button">Play</button>');

		expect(pressKey(button, 'Space')).toBe(true);
		expect(pressKey(field, 'Space')).toBe(false);
		field.focus();
		expect(pressKey(field, 'Space')).toBe(false);
		field.blur();
		expect(pressKey(document.body, 'Space')).toBe(true);
	});

	it('leaves every other key alone, also outside a text field', () => {
		for (const code of ['Enter', 'Escape', 'ArrowUp', 'ArrowDown', 'Tab', 'KeyZ', 'Delete']) {
			expect(pressKey(document.body, code), code).toBe(false);
		}
	});

	it('leaves Shift+F10, the keyboard route to a context menu, to the page', () => {
		expect(pressKey(focused('<li tabindex="0">song</li>'), 'F10', { shiftKey: true })).toBe(false);
	});

	it('leaves a key with Ctrl, Alt or Meta held to the page', () => {
		for (const modifiers of [{ ctrlKey: true }, { altKey: true }, { metaKey: true }]) {
			expect(pressKey(document.body, 'F5', modifiers)).toBe(false);
			expect(pressKey(document.body, 'Space', modifiers)).toBe(false);
		}
	});

	it('takes the key before an element that stops the event can', () => {
		const button = focused('<button type="button">Play</button>');
		button.addEventListener('keydown', (event) => event.stopPropagation());

		expect(pressKey(button, 'Space')).toBe(true);
	});

	it('stops when it is told to', () => {
		stopCapturing();

		expect(pressKey(document.body, 'Space')).toBe(false);
		expect(pressKey(document.body, 'F5')).toBe(false);
	});
});

describe('captureAppKeys and Enter', () => {
	let stopCapturing: () => void;

	beforeEach(() => {
		stopCapturing = captureAppKeys();
	});

	afterEach(() => {
		stopCapturing();
		document.body.innerHTML = '';
	});

	const CHECKBOX = '<input type="checkbox" />';
	const SWITCH = '<input type="checkbox" role="switch" />';
	const RADIO = '<input type="radio" name="choice" />';

	const pressEnter = (target: EventTarget, init: KeyboardEventInit = {}) =>
		pressKey(target, 'Enter', { key: 'Enter', ...init });

	it.each([
		['a checkbox', CHECKBOX],
		['a switch', SWITCH]
	])('turns %s on and off again, as a click does', (_name, markup) => {
		const control = focused(markup) as HTMLInputElement;
		const changed = vi.fn(() => control.checked);
		control.addEventListener('change', changed);

		expect(pressEnter(control)).toBe(true);
		expect(control.checked).toBe(true);
		expect(pressEnter(control)).toBe(true);

		expect(control.checked).toBe(false);
		expect(changed.mock.results.map(({ value }) => value)).toEqual([true, false]);
	});

	it.each([
		['checkbox', CHECKBOX],
		['switch', SWITCH],
		['radio button', RADIO]
	])('operates a %s in a web component', (_name, markup) => {
		const control = focusedInShadowRoot(markup) as HTMLInputElement;

		expect(pressEnter(control, { composed: true })).toBe(true);

		expect(control.checked).toBe(true);
	});

	it('chooses a radio button', () => {
		const radio = focused(RADIO) as HTMLInputElement;

		expect(pressEnter(radio)).toBe(true);

		expect(radio.checked).toBe(true);
	});

	/** A held Enter must not flip it on and off, and must not submit the form around it either. */
	it('switches once for a key that is held', () => {
		const control = focused(SWITCH) as HTMLInputElement;

		pressEnter(control);
		expect(pressEnter(control, { repeat: true })).toBe(true);

		expect(control.checked).toBe(true);
	});

	it.each([
		['Ctrl', { ctrlKey: true }],
		['Alt', { altKey: true }],
		['Shift', { shiftKey: true }],
		['Meta', { metaKey: true }]
	])('leaves Enter to the page while %s is held', (_name, modifiers) => {
		const control = focused(CHECKBOX) as HTMLInputElement;

		expect(pressEnter(control, modifiers)).toBe(false);

		expect(control.checked).toBe(false);
	});

	it.each([
		['a button', '<button type="button">Play</button>'],
		['a text field', '<input type="text" />'],
		['a link', '<a href="#a">a</a>'],
		['a list to choose from', '<select><option>a</option></select>'],
		['a slider', '<input type="range" />'],
		['a part of the page', '<div tabindex="0"></div>']
	])('leaves Enter on %s to the page', (_name, markup) => {
		expect(pressEnter(focused(markup))).toBe(false);
	});

	it('leaves a switch alone when the page did something else with Enter', () => {
		const control = focused(SWITCH) as HTMLInputElement;
		control.addEventListener('keydown', (event) => event.preventDefault());

		pressEnter(control);

		expect(control.checked).toBe(false);
	});

	it('does nothing any more once it stops', () => {
		const control = focused(SWITCH) as HTMLInputElement;
		stopCapturing();

		expect(pressEnter(control)).toBe(false);

		expect(control.checked).toBe(false);
	});
});
