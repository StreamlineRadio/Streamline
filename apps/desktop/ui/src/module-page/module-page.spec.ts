import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { openModulePage } from './module-page';
import { ARE_YOU_THERE } from './page-message';

const MODULE_ID = 'com.alice.jingles';

/** The page adds its listeners to the window for good, so each test takes them away again. */
const stopListening = new Set<() => void>();
const addEventListener = window.addEventListener;
const fetchFromHost = vi.fn();

function openPage(importModule: (url: string) => Promise<unknown> = () => Promise.resolve()) {
	const postMessage = vi.fn();
	const host = { postMessage } as unknown as Window;
	const opened = openModulePage({
		moduleId: MODULE_ID,
		entry: 'abc123/index.js',
		host,
		importModule
	});
	const told = () => postMessage.mock.calls.map(([message]) => message.event);
	/** jsdom takes no plain object for the source of a message. */
	const hears = (source: unknown, data: unknown) =>
		window.dispatchEvent(Object.assign(new Event('message'), { source, data }));
	return { postMessage, opened, told, host, hears };
}

function dragFiles(type: string, types = ['Files']) {
	const event = new MouseEvent(type, { bubbles: true, cancelable: true });
	const dataTransfer = { types, dropEffect: 'copy' };
	document.body.dispatchEvent(Object.assign(event, { dataTransfer }));
	return { prevented: event.defaultPrevented, dataTransfer };
}

describe('openModulePage', () => {
	beforeEach(() => {
		fetchFromHost.mockReset().mockRejectedValue(new TypeError('gone'));
		vi.stubGlobal('fetch', fetchFromHost);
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
		vi.unstubAllGlobals();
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

	it('tells the host as well, also when it fails, and goes on when that does not work', async () => {
		vi.spyOn(console, 'error').mockReturnValue();
		const loaded = new URL('loaded', document.baseURI);
		let finish = () => {};
		const { opened, told } = openPage(
			() => new Promise((resolve) => (finish = () => resolve(null)))
		);
		expect(fetchFromHost).not.toHaveBeenCalled();
		finish();
		await opened;
		expect(fetchFromHost).toHaveBeenCalledExactlyOnceWith(loaded);
		expect(told()).toEqual(['opened', 'loaded']);

		await openPage(() => Promise.reject(new Error('no such file'))).opened;
		expect(fetchFromHost).toHaveBeenCalledTimes(2);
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

	it('does nothing in a frame when there is no module', async () => {
		const back = vi.spyOn(history, 'back').mockReturnValue();
		const postMessage = vi.fn();
		const importModule = vi.fn();

		await openModulePage({ host: { postMessage } as unknown as Window, importModule });

		expect(back).not.toHaveBeenCalled();
		expect(postMessage).not.toHaveBeenCalled();
		expect(importModule).not.toHaveBeenCalled();
	});

	it('goes back to the app from the page of an error too', async () => {
		const back = vi.spyOn(history, 'back').mockReturnValue();

		await openModulePage({ host: window, importModule: vi.fn() });

		expect(back).toHaveBeenCalledOnce();
	});

	it.each(['open', 'write', 'writeln'] as const)(
		'has no document.%s for the module, which would take the listeners of the host away',
		async (name) => {
			const attempts = [
				() => document[name]('new'),
				() => Reflect.apply(Document.prototype[name], document, ['new']),
				() => (Document.prototype[name] = vi.fn()),
				() => Object.defineProperty(Document.prototype, name, { value: vi.fn() })
			];
			const thrown: unknown[] = [];

			await openPage(async () => {
				for (const attempt of attempts) {
					try {
						attempt();
					} catch (err) {
						thrown.push(err);
					}
				}
			}).opened;

			expect(thrown).toEqual(attempts.map(() => expect.any(TypeError)));
		}
	);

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

	it('says that it is there when the window around it asks, also while the module loads', () => {
		const { told, host, hears } = openPage(() => new Promise(() => {}));

		hears(host, ARE_YOU_THERE);
		expect(told()).toEqual(['opened', 'here']);

		hears(host, 'something else');
		hears(window, ARE_YOU_THERE);
		expect(told()).toEqual(['opened', 'here']);
	});

	it('keeps the question of the window from the module, and no other message', () => {
		const heard: unknown[] = [];
		const { host, hears } = openPage(() => {
			const listen = (event: MessageEvent) => heard.push(event.data);
			window.addEventListener('message', listen, true);
			window.addEventListener('message', listen);
			return Promise.resolve();
		});

		hears(host, ARE_YOU_THERE);
		expect(heard).toEqual([]);

		hears(host, 'something else');
		expect(heard).toEqual(['something else', 'something else']);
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

	it('leaves what the module itself lets the user drag to the module', () => {
		openPage(() => {
			document.body.addEventListener('dragover', (event) => event.preventDefault(), {
				once: true
			});
			return Promise.resolve();
		});

		expect(dragFiles('dragover', ['text/plain']).dataTransfer.dropEffect).toBe('copy');
	});

	it('refuses a link that the module does not take', () => {
		openPage();

		const { prevented, dataTransfer } = dragFiles('dragover', ['text/plain', 'text/uri-list']);

		expect(prevented).toBe(true);
		expect(dataTransfer.dropEffect).toBe('none');
	});
});
