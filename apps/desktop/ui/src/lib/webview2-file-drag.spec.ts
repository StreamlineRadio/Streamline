import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { passFileDragsToHost } from './webview2-file-drag';

/** The type a song drag has (ADR 0004). */
const SONG = 'application/x-streamline-song';

/** jsdom has no `DataTransfer`. A folder and a file of an unknown kind have an empty type. */
function filesOfTypes(...types: string[]) {
	return {
		types: ['Files'],
		items: types.map((type) => ({ kind: 'file', type })),
		files: types.map((_type, index) => ({ name: `file ${index}` })),
		dropEffect: 'none'
	};
}

function drag(type: string, dataTransfer: object, init: MouseEventInit = {}): MouseEvent {
	const event = new MouseEvent(type, { bubbles: true, cancelable: true, ...init });
	document.body.dispatchEvent(Object.assign(event, { dataTransfer }));
	return event;
}

describe('passFileDragsToHost', () => {
	const webview = { postMessage: vi.fn(), postMessageWithAdditionalObjects: vi.fn() };
	let stop = () => {};

	beforeEach(() => {
		vi.stubGlobal('chrome', { webview });
		stop = passFileDragsToHost();
	});

	afterEach(() => {
		stop();
		vi.unstubAllGlobals();
		vi.restoreAllMocks();
		vi.clearAllMocks();
	});

	it.each(['dragenter', 'dragover'])('says at a %s where files are, and takes them', (type) => {
		const files = filesOfTypes('audio/mpeg');

		const event = drag(type, files, { clientX: 120, clientY: 80 });

		expect(webview.postMessage).toHaveBeenCalledExactlyOnceWith(
			'{"fileDrag":"over","x":120,"y":80,"dragged":{"files":true,"folders":false}}'
		);
		expect(event.defaultPrevented).toBe(true);
		expect(files.dropEffect).toBe('copy');
	});

	it.each([
		{ types: ['audio/mpeg', 'text/plain'], dragged: { files: true, folders: false } },
		{ types: [''], dragged: { files: false, folders: true } },
		{ types: ['', 'audio/flac'], dragged: { files: true, folders: true } }
	])('takes an item without a type for a folder: $types', ({ types, dragged }) => {
		drag('dragover', filesOfTypes(...types));

		expect(webview.postMessage).toHaveBeenCalledExactlyOnceWith(
			expect.stringContaining(`"dragged":${JSON.stringify(dragged)}`)
		);
	});

	it('hands the dropped files over with the place and whether Shift was held', () => {
		const files = filesOfTypes('audio/mpeg', '');

		const event = drag('drop', files, { clientX: 40, clientY: 30, shiftKey: true });

		expect(webview.postMessageWithAdditionalObjects).toHaveBeenCalledExactlyOnceWith(
			'{"fileDrag":"dropped","x":40,"y":30,"shift":true}',
			files.files
		);
		expect(event.defaultPrevented).toBe(true);
	});

	it('ends the drag when WebView2 refuses to hand over what is dropped', () => {
		vi.spyOn(console, 'warn').mockImplementation(() => {});
		webview.postMessageWithAdditionalObjects.mockImplementationOnce(() => {
			throw new Error('unsupported object');
		});

		const event = drag('drop', filesOfTypes('message/rfc822'));

		expect(webview.postMessage).toHaveBeenCalledExactlyOnceWith('{"fileDrag":"left"}');
		expect(event.defaultPrevented).toBe(true);
	});

	it('says that the files left the window, not that they went on to another element', () => {
		drag('dragleave', filesOfTypes('audio/mpeg'), { relatedTarget: document.body });
		expect(webview.postMessage).not.toHaveBeenCalled();

		drag('dragleave', filesOfTypes('audio/mpeg'));
		expect(webview.postMessage).toHaveBeenCalledExactlyOnceWith('{"fileDrag":"left"}');
	});

	it('leaves the drag of a song or a text to the page', () => {
		const song = { types: [SONG, 'text/plain'], items: [], files: [], dropEffect: 'none' };

		const events = ['dragenter', 'dragover', 'dragleave', 'drop'].map((type) => drag(type, song));

		expect(events.some((event) => event.defaultPrevented)).toBe(false);
		expect(song.dropEffect).toBe('none');
		expect(webview.postMessage).not.toHaveBeenCalled();
		expect(webview.postMessageWithAdditionalObjects).not.toHaveBeenCalled();
	});

	it('does not take an image of a web page for a file, though the browser offers one', () => {
		const image = { ...filesOfTypes('image/png'), types: ['text/uri-list', 'text/html', 'Files'] };

		const events = ['dragenter', 'dragover', 'drop'].map((type) => drag(type, image));

		expect(events.some((event) => event.defaultPrevented)).toBe(false);
		expect(webview.postMessage).not.toHaveBeenCalled();
		expect(webview.postMessageWithAdditionalObjects).not.toHaveBeenCalled();
	});

	it('does nothing in a webview whose host hears of the drag itself', () => {
		stop();
		vi.stubGlobal('chrome', undefined);
		stop = passFileDragsToHost();

		const event = drag('dragover', filesOfTypes('audio/mpeg'));

		expect(event.defaultPrevented).toBe(false);
	});

	it('stops', () => {
		stop();

		drag('dragover', filesOfTypes('audio/mpeg'));

		expect(webview.postMessage).not.toHaveBeenCalled();
	});
});
