import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { openModulePage } from './module-page';

const MODULE_ID = 'com.alice.jingles';

/** The page adds its listeners to the window for good, so each test takes them away again. */
const stopListening = new Set<() => void>();
const addEventListener = window.addEventListener;

function openPage(importModule: (url: string) => Promise<unknown> = () => Promise.resolve()) {
	const postMessage = vi.fn();
	const opened = openModulePage({
		moduleId: MODULE_ID,
		entry: 'abc123/index.js',
		host: { postMessage } as unknown as Window,
		importModule
	});
	const told = () => postMessage.mock.calls.map(([message]) => message.event);
	return { postMessage, opened, told };
}

function dragFiles(type: string, types = ['Files']) {
	const event = new MouseEvent(type, { bubbles: true, cancelable: true });
	const dataTransfer = { types, dropEffect: 'copy' };
	document.body.dispatchEvent(Object.assign(event, { dataTransfer }));
	return { prevented: event.defaultPrevented, dataTransfer };
}

describe('openModulePage', () => {
	beforeEach(() => {
		vi.spyOn(window, 'addEventListener').mockImplementation(
			(type: string, listener: EventListenerOrEventListenerObject, options?: unknown) => {
				const eventOptions = options as AddEventListenerOptions;
				addEventListener.call(window, type, listener, eventOptions);
				stopListening.add(() => window.removeEventListener(type, listener, eventOptions));
			}
		);
	});

	afterEach(() => {
		stopListening.forEach((stop) => stop());
		stopListening.clear();
		document.body.innerHTML = '';
		vi.restoreAllMocks();
	});

	it('imports the module and tells the window around it when that is done', async () => {
		const importModule = vi.fn(() => Promise.resolve());

		const { opened, postMessage } = openPage(importModule);

		expect(importModule).toHaveBeenCalledExactlyOnceWith(
			new URL('abc123/index.js', document.baseURI).href
		);
		expect(postMessage.mock.calls).toEqual([[{ moduleId: MODULE_ID, event: 'opened' }, '*']]);
		await opened;
		expect(postMessage).toHaveBeenLastCalledWith({ moduleId: MODULE_ID, event: 'loaded' }, '*');
	});

	it('tells it when the module fails', async () => {
		const consoleError = vi.spyOn(console, 'error').mockReturnValue();
		const failure = new Error('no such file');

		const { opened, told } = openPage(() => Promise.reject(failure));
		await opened;

		expect(told()).toEqual(['opened', 'failed']);
		expect(consoleError).toHaveBeenCalledExactlyOnceWith(expect.any(String), failure);
	});

	it('goes back to the app, and imports nothing, when it is in no window of the app', async () => {
		const importModule = vi.fn();
		const back = vi.spyOn(history, 'back').mockReturnValue();

		await openModulePage({ moduleId: MODULE_ID, entry: 'index.js', host: window, importModule });

		expect(back).toHaveBeenCalledOnce();
		expect(importModule).not.toHaveBeenCalled();
	});

	it('tells it that the user works in the module, by a press and by the focus', async () => {
		const { opened, told } = openPage();
		await opened;
		const button = document.createElement('button');
		button.addEventListener('pointerdown', (event) => event.stopPropagation());
		document.body.append(button);

		button.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true }));
		expect(told()).toEqual(['opened', 'loaded', 'used']);

		window.dispatchEvent(new FocusEvent('focus'));
		expect(told()).toEqual(['opened', 'loaded', 'used', 'used']);
	});

	it('keeps Space and the F-keys from the module before its code runs', () => {
		const seen: boolean[] = [];
		openPage(() => {
			window.addEventListener('keydown', (event) => seen.push(event.defaultPrevented), true);
			return Promise.resolve();
		});

		for (const code of ['Space', 'F5', 'KeyZ']) {
			const event = new KeyboardEvent('keydown', { code, bubbles: true, cancelable: true });
			document.body.dispatchEvent(event);
		}

		expect(seen).toEqual([true, true, false]);
	});

	it('refuses files that are dragged over it, and the module does not hear of them', () => {
		const heard = vi.fn();
		openPage(() => {
			for (const type of ['dragenter', 'dragover', 'drop']) {
				window.addEventListener(type, heard, true);
			}
			return Promise.resolve();
		});

		for (const type of ['dragenter', 'dragover', 'drop']) {
			const { prevented, dataTransfer } = dragFiles(type);
			expect(prevented, type).toBe(true);
			expect(dataTransfer.dropEffect, type).toBe('none');
		}
		expect(heard).not.toHaveBeenCalled();
	});

	it('leaves what the module itself lets the user drag alone', () => {
		const heard = vi.fn();
		openPage(() => {
			window.addEventListener('dragover', heard, true);
			return Promise.resolve();
		});

		const { prevented, dataTransfer } = dragFiles('dragover', ['text/plain']);

		expect(prevented).toBe(false);
		expect(dataTransfer.dropEffect).toBe('copy');
		expect(heard).toHaveBeenCalledOnce();
	});
});
