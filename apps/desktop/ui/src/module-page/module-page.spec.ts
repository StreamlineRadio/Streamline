import type { HostApi, Mount } from '@streamline/components';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { openModulePage, type ModulePage } from './module-page';
import { ARE_YOU_THERE } from './page-message';
import type { HostMessage } from './port-messages';

const MODULE_ID = 'com.alice.jingles';
const NO_MOUNT = "abc123/index.js doesn't export mount(element, hostApi)";

/** The page adds its listeners to the window for good, so each test takes them away again. */
const stopListening = new Set<() => void>();
const addEventListener = window.addEventListener;

/** A module that runs this when its file loads, and mounts nothing. */
const moduleThat =
	(run: () => void): ModulePage['importModule'] =>
	async () => {
		run();
		return { mount: () => {} };
	};

function openPage(
	importModule: ModulePage['importModule'] = moduleThat(() => {}),
	{ isAnswered = true, languages }: { isAnswered?: boolean; languages?: string } = {}
) {
	document.body.innerHTML = '<div id="module"></div>';
	const connect = ([port]: MessagePort[]) =>
		port?.postMessage({
			kind: 'connected',
			instanceId: 'jingles-1',
			language: 'nl',
			theme: { '--color-primary-900': '#243741' }
		} satisfies HostMessage);
	const postMessage = vi.fn(
		(_message: { event: string }, _target: string, ports: MessagePort[]) => {
			if (isAnswered) connect(ports);
		}
	);
	const host = { postMessage } as unknown as Window;
	const opened = openModulePage({
		moduleId: MODULE_ID,
		entry: 'abc123/index.js',
		languages,
		host,
		importModule
	});
	const told = () => postMessage.mock.calls.map(([message]) => message.event);
	/** jsdom takes no plain object for the source of a message. */
	const hears = (source: unknown, data: unknown) =>
		window.dispatchEvent(Object.assign(new Event('message'), { source, data }));
	const answer = () => connect(postMessage.mock.calls[0][2]);
	return { postMessage, opened, told, host, hears, answer };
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
		document.documentElement.removeAttribute('style');
		document.documentElement.removeAttribute('lang');
		vi.unstubAllGlobals();
		vi.restoreAllMocks();
	});

	it('mounts the module with hostApi, and tells the window around it when that is done', async () => {
		let isDone = () => {};
		const mount = vi.fn<Mount>(() => new Promise((resolve) => (isDone = resolve)));
		const importModule = vi.fn(() => Promise.resolve({ mount }));

		const { opened, postMessage, told } = openPage(importModule);

		const event = { moduleId: MODULE_ID, event: 'opened' };
		expect(postMessage.mock.calls).toEqual([[event, '*', [expect.any(MessagePort)]]]);
		await vi.waitFor(() => expect(mount).toHaveBeenCalledOnce());
		expect(importModule).toHaveBeenCalledExactlyOnceWith(
			new URL('abc123/index.js', document.baseURI).href
		);
		const element = document.querySelector('#module');
		const hostApi: Partial<HostApi> = { instanceId: 'jingles-1' };
		expect(mount).toHaveBeenCalledWith(element, expect.objectContaining(hostApi));
		expect(told()).toEqual(['opened']);

		isDone();
		await opened;
		expect(postMessage).toHaveBeenLastCalledWith({ moduleId: MODULE_ID, event: 'loaded' }, '*', []);
	});

	it('has the theme and the texts of the module in place before it mounts', async () => {
		const files = vi.fn(async () => new Response('{"play":"Afspelen"}'));
		vi.stubGlobal('fetch', files);
		const seen: string[] = [];
		const mount: Mount = (_element, hostApi) => {
			const { style, lang } = document.documentElement;
			seen.push(style.getPropertyValue('--color-primary-900'), lang, hostApi.text('play'));
		};

		await openPage(async () => ({ mount }), { languages: 'en nl' }).opened;

		expect(seen).toEqual(['#243741', 'nl', 'Afspelen']);
		const folder = new URL('abc123/messages/', document.baseURI).href;
		expect(files.mock.calls).toEqual([[`${folder}nl.json`], [`${folder}en.json`]]);
	});

	it('looks for no texts when the module has no files for them', async () => {
		const files = vi.fn();
		vi.stubGlobal('fetch', files);

		await openPage(undefined, { languages: '' }).opened;

		expect(files).not.toHaveBeenCalled();
	});

	it('runs nothing of the module before the host has answered', async () => {
		const importModule = vi.fn(moduleThat(() => {}));
		const { opened, answer } = openPage(importModule, { isAnswered: false });

		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(importModule).not.toHaveBeenCalled();

		answer();
		await opened;
		expect(importModule).toHaveBeenCalledOnce();
	});

	const failure = new Error('no such file');
	it.each<[string, ModulePage['importModule'], unknown]>([
		['does not load', () => Promise.reject(failure), failure],
		['has no mount', () => Promise.resolve({}), expect.objectContaining({ message: NO_MOUNT })],
		['fails in mount', async () => ({ mount: () => Promise.reject(failure) }), failure]
	])('tells it when the module %s', async (_what, importModule, failure) => {
		const consoleError = vi.spyOn(console, 'error').mockReturnValue();

		const { opened, told } = openPage(importModule);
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

			await openPage(
				moduleThat(() => {
					for (const attempt of attempts) {
						try {
							attempt();
						} catch (err) {
							thrown.push(err);
						}
					}
				})
			).opened;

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
		expect(told()).toEqual(['opened', 'loaded', 'used', 'pressed']);

		window.dispatchEvent(new FocusEvent('focus'));
		expect(told()).toEqual(['opened', 'loaded', 'used', 'pressed', 'focused']);
	});

	it('tells it that the user presses or lets go in it, also when the module hides that', async () => {
		const { opened, told } = openPage(
			moduleThat(() => {
				for (const type of ['pointerdown', 'pointerup']) {
					window.addEventListener(type, (event) => event.stopImmediatePropagation(), true);
				}
			})
		);
		await opened;

		document.body.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true }));
		document.body.dispatchEvent(new MouseEvent('pointerup', { bubbles: true }));

		expect(told()).toEqual(['opened', 'loaded', 'used', 'pressed', 'letGo']);
	});

	it('says that it is there when the window around it asks, also while the module loads', () => {
		const { told, host, hears } = openPage(() => new Promise(() => {}));

		hears(host, ARE_YOU_THERE);
		expect(told()).toEqual(['opened', 'here']);

		hears(host, 'something else');
		hears(window, ARE_YOU_THERE);
		expect(told()).toEqual(['opened', 'here']);
	});

	it('keeps the question of the window from the module, and no other message', async () => {
		const heard: unknown[] = [];
		const { host, hears, opened } = openPage(
			moduleThat(() => {
				const listen = (event: MessageEvent) => heard.push(event.data);
				window.addEventListener('message', listen, true);
				window.addEventListener('message', listen);
			})
		);
		await opened;

		hears(host, ARE_YOU_THERE);
		expect(heard).toEqual([]);

		hears(host, 'something else');
		expect(heard).toEqual(['something else', 'something else']);
	});

	it('keeps Space and the F-keys from the module before its code runs', async () => {
		const seen: boolean[] = [];
		await openPage(
			moduleThat(() =>
				window.addEventListener('keydown', (event) => seen.push(event.defaultPrevented), true)
			)
		).opened;

		for (const code of ['Space', 'F5', 'KeyZ']) {
			const event = new KeyboardEvent('keydown', { code, bubbles: true, cancelable: true });
			document.body.dispatchEvent(event);
		}

		expect(seen).toEqual([true, true, false]);
	});

	it('refuses files that are dragged over it, and the module does not hear of them', async () => {
		const heard = vi.fn();
		await openPage(
			moduleThat(() => {
				for (const type of ['dragenter', 'dragover', 'drop']) {
					window.addEventListener(type, heard, true);
				}
			})
		).opened;

		for (const type of ['dragenter', 'dragover', 'drop']) {
			const { prevented, dataTransfer } = dragFiles(type);
			expect(prevented, type).toBe(true);
			expect(dataTransfer.dropEffect, type).toBe('none');
		}
		expect(heard).not.toHaveBeenCalled();
	});

	it('leaves what the module itself lets the user drag to the module', async () => {
		await openPage(
			moduleThat(() =>
				document.body.addEventListener('dragover', (event) => event.preventDefault(), {
					once: true
				})
			)
		).opened;

		expect(dragFiles('dragover', ['text/plain']).dataTransfer.dropEffect).toBe('copy');
	});

	it('refuses a link that the module does not take', () => {
		openPage();

		const { prevented, dataTransfer } = dragFiles('dragover', ['text/plain', 'text/uri-list']);

		expect(prevented).toBe(true);
		expect(dataTransfer.dropEffect).toBe('none');
	});
});
