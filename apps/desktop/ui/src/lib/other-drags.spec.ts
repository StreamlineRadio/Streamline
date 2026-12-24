import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { refuseOtherDrags } from './other-drags';

const LINK = ['text/plain', 'text/html', 'text/uri-list'];
const TEXT = ['text/plain', 'text/html'];
/** What WebKitGTK shows for files and folders, also when the file manager offers text with them. */
const FILES_IN_WEBKITGTK = ['text/uri-list', 'text/html'];
/** An image of a web page in WebView2: the browser offers it as a file as well. */
const IMAGE_IN_WEBVIEW2 = ['text/uri-list', 'text/html', 'Files'];

/** jsdom has no `DataTransfer`. */
function drag(type: string, target: Element, types: string[]) {
	const dataTransfer = { types, dropEffect: 'copy' };
	const event = new MouseEvent(type, { bubbles: true, cancelable: true });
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
	])('refuses $what of another program on the page and in a text field', ({ types }) => {
		for (const target of [list, field, document.body]) {
			for (const type of ['dragenter', 'dragover', 'drop']) {
				expect(drag(type, target, types).isRefused, `${type} on ${target.tagName}`).toBe(true);
			}
		}
	});

	it('leaves files of the file manager to a host that hears of the drag itself', () => {
		for (const type of ['dragenter', 'dragover', 'drop']) {
			expect(drag(type, list, FILES_IN_WEBKITGTK).event.defaultPrevented, type).toBe(false);
		}
	});

	it('refuses an image of a page in WebView2, where the page passes files on', () => {
		stop();
		vi.stubGlobal('chrome', { webview: {} });
		stop = refuseOtherDrags();

		for (const type of ['dragenter', 'dragover', 'drop']) {
			expect(drag(type, list, IMAGE_IN_WEBVIEW2).isRefused, type).toBe(true);
		}
	});

	it('leaves a drag that something in the page took', () => {
		list.addEventListener('dragover', (event) => event.preventDefault());

		expect(drag('dragover', list, ['application/x-streamline-song']).isRefused).toBe(false);
	});

	it('lets the user move text of the app itself into a text field, and nowhere else', () => {
		drag('dragstart', field, TEXT);

		expect(drag('dragover', field, TEXT).event.defaultPrevented).toBe(false);
		expect(drag('dragover', list, TEXT).isRefused).toBe(true);

		drag('dragend', field, TEXT);
		expect(drag('dragover', field, TEXT).isRefused).toBe(true);
	});

	it('refuses a link of the app itself outside a text field', () => {
		drag('dragstart', list, LINK);

		expect(drag('drop', list, LINK).isRefused).toBe(true);
	});
});
