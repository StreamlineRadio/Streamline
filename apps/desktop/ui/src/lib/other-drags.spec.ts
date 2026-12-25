import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { refuseOtherDrags } from './other-drags';

const LINK = ['text/plain', 'text/html', 'text/uri-list'];
const TEXT = ['text/plain', 'text/html'];
/** What WebKitGTK shows for files and folders, also when the file manager offers text with them. */
const FILES_IN_WEBKITGTK = ['text/uri-list', 'text/html'];
/** An image of a web page in WebView2: the browser offers it as a file as well. */
const IMAGE_IN_WEBVIEW2 = ['text/uri-list', 'text/html', 'Files'];

const LINUX = 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko)';
const WINDOWS = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko)';
const MACOS = 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML)';

/** jsdom has no `DataTransfer`. */
function drag(type: string, target: Element, types: string[]) {
	const dataTransfer = { types, dropEffect: 'copy' };
	const event = new MouseEvent(type, { bubbles: true, cancelable: true, composed: true });
	target.dispatchEvent(Object.assign(event, { dataTransfer }));
	return { isRefused: event.defaultPrevented && dataTransfer.dropEffect === 'none', event };
}

describe('refuseOtherDrags', () => {
	let stop = () => {};
	let field: HTMLInputElement;
	let list: HTMLElement;

	beforeEach(() => {
		document.body.innerHTML = '<ul></ul><input />';
		field = document.querySelector('input')!;
		list = document.querySelector('ul')!;
		vi.stubGlobal('navigator', { userAgent: LINUX });
		stop = refuseOtherDrags();
	});

	afterEach(() => {
		stop();
		vi.unstubAllGlobals();
		document.body.innerHTML = '';
	});

	it.each([
		{ what: 'a link', types: LINK },
		{ what: 'text or an image of a page', types: TEXT }
	])('refuses $what of another program outside text fields', ({ types }) => {
		for (const target of [list, document.body]) {
			for (const type of ['dragenter', 'dragover', 'drop']) {
				expect(drag(type, target, types).isRefused, `${type} on ${target.tagName}`).toBe(true);
			}
		}
	});

	it.each([
		{ what: 'a text input', markup: '<input />', selector: 'input' },
		{ what: 'a search field', markup: '<input type="search" />', selector: 'input' },
		{ what: 'a password field', markup: '<input type="password" />', selector: 'input' },
		{ what: 'a text area', markup: '<textarea></textarea>', selector: 'textarea' },
		{ what: 'editable text', markup: '<div contenteditable><p></p></div>', selector: 'p' }
	])('leaves a link and text of another program to $what', ({ markup, selector }) => {
		document.body.innerHTML = markup;
		const target = document.querySelector(selector)!;

		for (const types of [LINK, TEXT]) {
			for (const type of ['dragenter', 'dragover', 'drop']) {
				expect(drag(type, target, types).event.defaultPrevented, type).toBe(false);
			}
		}
	});

	it.each([
		{ what: 'a read-only field', markup: '<input readonly />', selector: 'input' },
		{ what: 'a disabled field', markup: '<textarea disabled></textarea>', selector: 'textarea' },
		{
			what: 'a field of a disabled group',
			markup: '<fieldset disabled><input /></fieldset>',
			selector: 'input'
		},
		{ what: 'a check box', markup: '<input type="checkbox" />', selector: 'input' },
		{ what: 'a slider', markup: '<input type="range" />', selector: 'input' },
		{ what: 'a file field', markup: '<input type="file" />', selector: 'input' },
		{
			what: 'text that is not editable in editable text',
			markup: '<div contenteditable><p contenteditable="false"></p></div>',
			selector: 'p'
		}
	])('refuses a link and text on $what, which takes no text', ({ markup, selector }) => {
		document.body.innerHTML = markup;
		const target = document.querySelector(selector)!;

		for (const types of [LINK, TEXT]) {
			expect(drag('dragover', target, types).isRefused).toBe(true);
		}
	});

	it('leaves text to a text field in a shadow tree', () => {
		const host = document.body.appendChild(document.createElement('div'));
		const shadow = host.attachShadow({ mode: 'open' });
		shadow.innerHTML = '<input /><span></span>';

		expect(drag('drop', shadow.querySelector('input')!, TEXT).event.defaultPrevented).toBe(false);
		expect(drag('drop', shadow.querySelector('span')!, TEXT).isRefused).toBe(true);
	});

	it('refuses what has no text in a text field', () => {
		expect(drag('dragover', field, ['application/x-something']).isRefused).toBe(true);
	});

	it('refuses a drag of the app itself that looks like files', () => {
		drag('dragstart', list, FILES_IN_WEBKITGTK);

		for (const type of ['dragenter', 'dragover', 'drop']) {
			expect(drag(type, list, FILES_IN_WEBKITGTK).isRefused, type).toBe(true);
		}
	});

	it('leaves files of the file manager to a host that hears of the drag itself', () => {
		for (const type of ['dragenter', 'dragover', 'drop']) {
			expect(drag(type, list, FILES_IN_WEBKITGTK).event.defaultPrevented, type).toBe(false);
		}
	});

	it.each([
		{ system: 'Windows', userAgent: WINDOWS },
		{ system: 'macOS', userAgent: MACOS }
	])('refuses the address of a file on $system, where no page has to leave it', ({ userAgent }) => {
		stop();
		vi.stubGlobal('navigator', { userAgent });
		stop = refuseOtherDrags();

		for (const types of [FILES_IN_WEBKITGTK, IMAGE_IN_WEBVIEW2]) {
			for (const type of ['dragenter', 'dragover', 'drop']) {
				expect(drag(type, list, types).isRefused, type).toBe(true);
			}
		}
	});

	it('leaves a drag that something in the page took', () => {
		list.addEventListener('dragover', (event) => event.preventDefault());

		expect(drag('dragover', list, ['application/x-streamline-song']).isRefused).toBe(false);
	});

	it('lets the user move what the app itself drags into a text field, and nowhere else', () => {
		const song = ['application/x-streamline-song'];
		drag('dragstart', field, song);

		expect(drag('dragover', field, song).event.defaultPrevented).toBe(false);
		expect(drag('dragover', list, song).isRefused).toBe(true);

		drag('dragend', field, song);
		expect(drag('dragover', field, song).isRefused).toBe(true);
	});

	it('leaves files to the host after a drag of the app whose source left the page', () => {
		const source = document.body.appendChild(document.createElement('p'));
		drag('dragstart', source, TEXT);
		source.remove();
		// It never gets to the window: the source is not in the page any more.
		drag('dragend', source, TEXT);

		for (const type of ['dragenter', 'dragover', 'drop']) {
			expect(drag(type, list, FILES_IN_WEBKITGTK).event.defaultPrevented, type).toBe(false);
		}
	});

	it('leaves files to the host after a drag that the page stopped before it began', () => {
		list.addEventListener('dragstart', (event) => event.preventDefault());

		drag('dragstart', list, TEXT);

		expect(drag('dragover', list, FILES_IN_WEBKITGTK).event.defaultPrevented).toBe(false);
	});

	it('refuses a link of the app itself outside a text field', () => {
		drag('dragstart', list, LINK);

		expect(drag('drop', list, LINK).isRefused).toBe(true);
	});
});
