import { clearMocks, mockConvertFileSrc } from '@tauri-apps/api/mocks';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { SvelteMap } from 'svelte/reactivity';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { commands } from '../lib/bindings';
import { HostStore } from '../lib/store.svelte';
import { METER_CANVAS, MeterCanvas } from '../meters/meter-canvas';
import { ARE_YOU_THERE, type PageMessage } from '../module-page/page-message';
import type { HostMessage } from '../module-page/port-messages';
import { overwriteGetLocale } from '../paraglide/runtime.js';
import { modulePageStates, MOST_UNANSWERED } from './module-pages';
import ModuleFrame from './ModuleFrame.svelte';

const { moduleOpening } = vi.hoisted(() => ({ moduleOpening: vi.fn() }));

vi.mock('../lib/bindings', () => ({ commands: { moduleOpening, moduleDragInput: vi.fn() } }));

const MODULE_ID = 'com.alice.jingles';
const FAILURE = "This module can't be loaded.";

/** The host answers, and what waits for that goes on. */
async function hostKnows() {
	for (let i = 0; i < 10; i++) await tick();
}

const propsOf = (windowId: string, moduleId = MODULE_ID) => ({
	windowId,
	moduleId,
	run: 1,
	instanceId: windowId,
	store: new HostStore(),
	showToast: () => () => {}
});

const withCanvas = (props: ReturnType<typeof propsOf>) => ({
	props,
	context: new Map([[METER_CANVAS, new MeterCanvas()]])
});

async function renderFrame({ resizable = false } = {}) {
	const showToast = vi.fn(() => closeToast);
	const closeToast = vi.fn();
	const meterCanvas = new MeterCanvas();
	const { container, rerender, unmount } = render(ModuleFrame, {
		props: { ...propsOf('jingles-1'), showToast, resizable },
		context: new Map([[METER_CANVAS, meterCanvas]])
	});
	await hostKnows();
	const frame = screen.getByTitle<HTMLIFrameElement>(MODULE_ID);
	return { container, rerender, unmount, frame, showToast, closeToast, meterCanvas };
}

/** The page of the module opens with a port of its own, and gives its end of that. */
async function opensWithPort(frame: HTMLIFrameElement) {
	const { port1, port2 } = new MessageChannel();
	const received: HostMessage[] = [];
	port1.onmessage = ({ data }) => received.push(data);
	const data = { moduleId: MODULE_ID, event: 'opened' };
	const source = frame.contentWindow;
	window.dispatchEvent(new MessageEvent('message', { source, data, ports: [port2] }));
	await tick();
	return { port: port1, received };
}

const showsToast = (port: MessagePort, text: string) =>
	port.postMessage(JSON.stringify({ id: 1, kind: 'showToast', toast: { kind: 'info', text } }));

async function receive(source: Window | null, data: unknown) {
	window.dispatchEvent(new MessageEvent('message', { source, data }));
	await tick();
}

const says = (frame: HTMLIFrameElement, event: PageMessage['event'], moduleId = MODULE_ID) =>
	receive(frame.contentWindow, { moduleId, event });

/** Such as the page of an error. */
async function loadsWithoutPage(frame: HTMLIFrameElement) {
	await fireEvent.load(frame);
	await vi.advanceTimersByTimeAsync(1000);
}

const isShown = (frame: HTMLIFrameElement) => !frame.classList.contains('invisible');

describe('ModuleFrame', () => {
	beforeEach(() => {
		mockConvertFileSrc('linux');
		moduleOpening.mockReset().mockResolvedValue(null);
	});

	afterEach(() => {
		// First: when a frame goes, the next one opens.
		cleanup();
		clearMocks();
		overwriteGetLocale(() => 'en');
		vi.restoreAllMocks();
		vi.unstubAllGlobals();
	});

	it('opens the page of the module, in a sandbox without an origin', async () => {
		const { frame } = await renderFrame();

		expect(frame.src).toBe('streamline-module://localhost/com.alice.jingles/');
		expect(frame.getAttribute('sandbox')).toBe('allow-scripts allow-forms');
		expect(frame).not.toHaveAttribute('allow');
	});

	it('finds the page where Windows has it', async () => {
		mockConvertFileSrc('windows');

		const { frame } = await renderFrame();

		expect(frame.src).toBe('http://streamline-module.localhost/com.alice.jingles/');
	});

	it('has the meters of the module drawn once its page shows', async () => {
		const { frame, meterCanvas } = await renderFrame();
		const layOut = vi.spyOn(meterCanvas, 'layOut');

		await says(frame, 'opened');
		expect(layOut).not.toHaveBeenCalled();
		await says(frame, 'loaded');

		expect(layOut).toHaveBeenCalledOnce();
	});

	it('shows the module once it has loaded, and until then that it is loading', async () => {
		const { frame } = await renderFrame();
		expect(isShown(frame)).toBe(false);
		expect(screen.getByRole('status')).toHaveTextContent('Loading the module…');

		await says(frame, 'opened');
		await fireEvent.load(frame);
		expect(isShown(frame)).toBe(false);
		await says(frame, 'loaded');

		expect(isShown(frame)).toBe(true);
		expect(screen.getByRole('status')).toBeEmptyDOMElement();
	});

	it('says so when the module fails, in the language of the app', async () => {
		overwriteGetLocale(() => 'nl');
		const { frame } = await renderFrame();

		await says(frame, 'opened');
		await says(frame, 'failed');

		expect(isShown(frame)).toBe(false);
		expect(screen.getByRole('status')).toHaveTextContent('Deze module kan niet worden geladen.');
	});

	it('says so when there is no page for the module', async () => {
		vi.useFakeTimers();
		const { frame } = await renderFrame();

		await loadsWithoutPage(frame);
		vi.useRealTimers();

		expect(isShown(frame)).toBe(false);
		expect(screen.getByRole('status')).toHaveTextContent(FAILURE);
	});

	it('does not say that before the page had a moment to say that it is there', async () => {
		vi.useFakeTimers();
		const { frame } = await renderFrame();

		await fireEvent.load(frame);
		await vi.advanceTimersByTimeAsync(900);
		expect(screen.getByRole('status')).toHaveTextContent('Loading the module…');
		await says(frame, 'opened');
		await vi.advanceTimersByTimeAsync(5000);
		vi.useRealTimers();

		expect(screen.getByRole('status')).toHaveTextContent('Loading the module…');
	});

	// After a page that hung, WebKitGTK only ends it when no script of the app comes due meanwhile.
	it('waits no longer once the page says that it is there, before or after the frame has loaded', async () => {
		vi.useFakeTimers();
		const { frame } = await renderFrame();
		await fireEvent.load(frame);
		const whileItWaits = vi.getTimerCount();

		await says(frame, 'opened');
		expect(vi.getTimerCount()).toBe(whileItWaits - 1);
		await fireEvent.load(frame);
		expect(vi.getTimerCount()).toBe(whileItWaits - 1);
		vi.useRealTimers();
	});

	it('starts over with the next run while the page of the last one is still awaited', async () => {
		vi.useFakeTimers();
		const { frame, rerender } = await renderFrame();
		await fireEvent.load(frame);

		await rerender({ run: 2 });
		await vi.advanceTimersByTimeAsync(5000);
		vi.useRealTimers();

		expect(screen.getByRole('status')).toHaveTextContent('Loading the module…');
	});

	it('takes the word of a page that comes long after the frame has loaded', async () => {
		vi.useFakeTimers();
		const { frame } = await renderFrame();

		await loadsWithoutPage(frame);
		vi.useRealTimers();
		await says(frame, 'opened');
		expect(screen.getByRole('status')).toHaveTextContent('Loading the module…');
		await says(frame, 'loaded');

		expect(isShown(frame)).toBe(true);
	});

	// A link that the sandbox blocks gives one as well.
	it('keeps showing the module when its frame loads again', async () => {
		const { frame } = await renderFrame();
		await says(frame, 'opened');
		await says(frame, 'loaded');

		await fireEvent.load(frame);

		expect(isShown(frame)).toBe(true);
	});

	it('throws the page of another module out', async () => {
		const { frame } = await renderFrame();
		await says(frame, 'opened');
		await says(frame, 'loaded');

		await says(frame, 'opened', 'com.alice.other');

		expect(screen.queryByTitle(MODULE_ID)).not.toBeInTheDocument();
		expect(screen.getByRole('status')).toHaveTextContent(FAILURE);
	});

	it('listens to nobody but its own frame', async () => {
		const { frame } = await renderFrame();

		await receive(window, { moduleId: MODULE_ID, event: 'loaded' });
		await receive(null, { moduleId: MODULE_ID, event: 'loaded' });
		await receive(frame.contentWindow, 'loaded');

		expect(isShown(frame)).toBe(false);
	});

	it('keeps showing the page when the user presses in it', async () => {
		const { frame } = await renderFrame();
		await says(frame, 'opened');
		await says(frame, 'loaded');
		await says(frame, 'pressed');
		await says(frame, 'letGo');

		expect(isShown(frame)).toBe(true);
	});

	it('asks the system about a press on Windows when the page says that there is one', async () => {
		vi.stubGlobal('chrome', { webview: {} });
		const moduleDragInput = vi
			.spyOn(commands, 'moduleDragInput')
			.mockResolvedValue({ pointer: null, keys: null, lastPress: null });
		const { frame } = await renderFrame();
		await says(frame, 'opened');
		expect(moduleDragInput).not.toHaveBeenCalled();

		await says(frame, 'pressed');

		expect(moduleDragInput).toHaveBeenCalledExactlyOnceWith('jingles-1');
	});

	it('has the focus like any other control once the user works in the module', async () => {
		const { container, frame } = await renderFrame();
		const onfocusin = vi.fn();
		container.addEventListener('focusin', onfocusin);
		const activeElement = vi.spyOn(document, 'activeElement', 'get');

		activeElement.mockReturnValue(document.body);
		await says(frame, 'used');
		expect(onfocusin).not.toHaveBeenCalled();

		activeElement.mockReturnValue(frame);
		await says(frame, 'used');
		expect(onfocusin).toHaveBeenCalledOnce();
		expect(onfocusin.mock.calls[0][0].target).toBe(frame);

		await says(frame, 'focused');
		expect(onfocusin).toHaveBeenCalledTimes(2);
	});

	describe('after a press elsewhere that leaves the focus in the frame', () => {
		async function pressElsewhere() {
			const { container, rerender, frame } = await renderFrame();
			const activeElement = vi.spyOn(document, 'activeElement', 'get').mockReturnValue(frame);
			await fireEvent.pointerDown(document.body);
			const onfocusin = vi.fn();
			container.addEventListener('focusin', onfocusin);
			return { rerender, frame, activeElement, onfocusin };
		}

		it('does not count the focus that the page had before', async () => {
			const { frame, onfocusin } = await pressElsewhere();

			await says(frame, 'focused');
			await fireEvent.pointerUp(document.body);
			await says(frame, 'focused');

			expect(onfocusin).not.toHaveBeenCalled();
		});

		it('counts a press in the page', async () => {
			const { frame, onfocusin } = await pressElsewhere();

			await says(frame, 'used');

			expect(onfocusin).toHaveBeenCalledOnce();
		});

		it('counts the focus that comes back into the page', async () => {
			const { frame, onfocusin } = await pressElsewhere();
			await fireEvent.pointerUp(document.body);

			await fireEvent.focusIn(document.body);
			await says(frame, 'focused');

			expect(onfocusin).toHaveBeenCalledOnce();
		});

		it('counts the focus once the press did take it out of the page', async () => {
			const { frame, activeElement, onfocusin } = await pressElsewhere();
			activeElement.mockReturnValue(document.body);
			await fireEvent.pointerUp(document.body);

			activeElement.mockReturnValue(frame);
			await says(frame, 'focused');

			expect(onfocusin).toHaveBeenCalledOnce();
		});

		it('counts the focus of the page of the next run', async () => {
			const { rerender, activeElement, onfocusin } = await pressElsewhere();
			await fireEvent.pointerUp(document.body);

			await rerender({ run: 2 });
			await hostKnows();
			const nextFrame = screen.getByTitle<HTMLIFrameElement>(MODULE_ID);
			activeElement.mockReturnValue(nextFrame);
			await says(nextFrame, 'focused');

			expect(onfocusin).toHaveBeenCalledOnce();
			expect(onfocusin.mock.calls[0][0].target).toBe(nextFrame);
		});
	});

	describe('in the settings dialog', () => {
		async function renderInSettings() {
			const values = new SvelteMap([['fade', 3]]);
			const pageSettings = {
				get values() {
					return Object.fromEntries(values);
				},
				save: vi.fn(async () => null),
				setUnsaved: vi.fn(),
				setMissing: vi.fn(),
				focusPage: vi.fn(),
				close: vi.fn()
			};
			const { rerender } = render(ModuleFrame, {
				windowId: MODULE_ID,
				moduleId: MODULE_ID,
				run: 1,
				instanceId: MODULE_ID,
				store: new HostStore(),
				settings: pageSettings
			});
			await hostKnows();
			const frame = screen.getByTitle<HTMLIFrameElement>(`${MODULE_ID}: Settings`);
			return { frame, values, pageSettings, rerender };
		}

		it('opens the page for the settings in the same sandbox, without a meter canvas', async () => {
			const { frame } = await renderInSettings();

			expect(frame.src).toBe('streamline-module://localhost/com.alice.jingles/settings');
			expect(frame.getAttribute('sandbox')).toBe('allow-scripts allow-forms');
			await says(frame, 'opened');
			await says(frame, 'loaded');
			expect(isShown(frame)).toBe(true);
		});

		it('gives the page the values, and again when they change', async () => {
			const { frame, values } = await renderInSettings();
			const { received } = await opensWithPort(frame);
			await vi.waitFor(() => expect(received).toHaveLength(1));
			expect(received[0]).toMatchObject({ kind: 'connected', settings: { fade: 3 } });

			values.set('fade', 4);

			await vi.waitFor(() => expect(received).toHaveLength(2));
			expect(received[1]).toEqual({ kind: 'settingsChanged', values: { fade: 4 } });
		});

		it('says that the page is missing when it does not load, or is gone, and when it is back', async () => {
			const { frame, pageSettings } = await renderInSettings();
			expect(pageSettings.setMissing).toHaveBeenLastCalledWith(false);

			await says(frame, 'opened');
			await says(frame, 'failed');
			expect(pageSettings.setMissing).toHaveBeenLastCalledWith(true);

			await says(frame, 'opened');
			await says(frame, 'loaded');
			expect(pageSettings.setMissing).toHaveBeenLastCalledWith(false);
		});

		it('says that the page is missing when it only keeps loading, until it is there', async () => {
			vi.useFakeTimers();
			try {
				const { frame, pageSettings, rerender } = await renderInSettings();
				await says(frame, 'opened');
				await vi.advanceTimersByTimeAsync(9000);
				await rerender({ run: 2 });
				expect(pageSettings.setMissing).not.toHaveBeenCalledWith(true);

				await vi.advanceTimersByTimeAsync(1000);
				expect(pageSettings.setMissing).toHaveBeenLastCalledWith(true);
				expect(screen.getByRole('status')).toHaveTextContent('Loading the module…');

				await says(screen.getByTitle<HTMLIFrameElement>(frame.title), 'loaded');
				expect(pageSettings.setMissing).toHaveBeenLastCalledWith(false);
			} finally {
				vi.useRealTimers();
			}
		});

		it('has nothing unsaved any more once the page is gone', async () => {
			const { frame, pageSettings, rerender } = await renderInSettings();
			const { port } = await opensWithPort(frame);
			port.postMessage(JSON.stringify({ id: 1, kind: 'setUnsaved', unsaved: true }));
			await vi.waitFor(() => expect(pageSettings.setUnsaved).toHaveBeenLastCalledWith(true));

			await rerender({ run: null });

			expect(pageSettings.setUnsaved).toHaveBeenLastCalledWith(false);
		});
	});

	describe('in a dialog that the module opened', () => {
		async function renderInDialog() {
			const dialog = {
				title: 'Rename',
				value: { name: 'Intro' },
				setUnsaved: vi.fn(),
				setMissing: vi.fn(),
				focusPage: vi.fn(),
				close: vi.fn(),
				answer: vi.fn()
			};
			const { rerender } = render(ModuleFrame, {
				windowId: 'jingles-1',
				moduleId: MODULE_ID,
				run: 1,
				instanceId: 'jingles-1',
				store: new HostStore(),
				dialog
			});
			await hostKnows();
			const frame = screen.getByTitle<HTMLIFrameElement>(`${MODULE_ID}: Rename`);
			return { frame, dialog, rerender };
		}

		it('opens the page for a dialog in the same sandbox, with what the window gave along', async () => {
			const { frame } = await renderInDialog();

			expect(frame.src).toBe('streamline-module://localhost/com.alice.jingles/dialog');
			expect(frame.getAttribute('sandbox')).toBe('allow-scripts allow-forms');
			const { received } = await opensWithPort(frame);
			await vi.waitFor(() => expect(received).toHaveLength(1));
			expect(received[0]).toMatchObject({ dialog: { value: { name: 'Intro' } } });
		});

		it('gives the page the keyboard once it shows', async () => {
			const { frame, dialog } = await renderInDialog();
			await says(frame, 'opened');
			expect(dialog.focusPage).not.toHaveBeenCalled();
			dialog.focusPage.mockImplementation(() => expect(isShown(frame)).toBe(true));

			await says(frame, 'loaded');

			expect(dialog.focusPage).toHaveBeenCalledOnce();
		});

		it('says that the page is missing when it does not load', async () => {
			vi.useFakeTimers();
			const { frame, dialog } = await renderInDialog();

			await loadsWithoutPage(frame);
			vi.useRealTimers();

			expect(dialog.setMissing).toHaveBeenLastCalledWith(true);
			expect(screen.getByRole('status')).toHaveTextContent(FAILURE);
		});
	});

	// It would take the moves of the pointer from the window that the user drags over it.
	it.each(['pointerup', 'pointercancel'])(
		'leaves the pointer alone from a press in the app until a %s',
		async (end) => {
			const { frame } = await renderFrame();
			const takesPointer = () => !frame.classList.contains('pointer-events-none');
			expect(takesPointer()).toBe(true);

			await fireEvent(document.body, new MouseEvent('pointerdown', { bubbles: true }));
			expect(takesPointer()).toBe(false);

			await fireEvent(document.body, new MouseEvent(end, { bubbles: true }));
			expect(takesPointer()).toBe(true);
		}
	);

	it('leaves the edges of a window that can be resized to that window', async () => {
		const { container } = await renderFrame({ resizable: true });

		expect(container.querySelectorAll('[data-resize-edge]')).toHaveLength(3);
	});

	it('keeps the whole of a window that the system resizes', async () => {
		const { container } = await renderFrame();

		expect(container.querySelector('[data-resize-edge]')).toBeNull();
	});

	it('connects the page of the module, for as long as its run lasts', async () => {
		const { frame, rerender, showToast, closeToast } = await renderFrame();

		const { port, received } = await opensWithPort(frame);
		showsToast(port, 'Hello');

		await vi.waitFor(() => expect(showToast).toHaveBeenCalledOnce());
		expect(received).toEqual([expect.objectContaining({ instanceId: 'jingles-1' })]);
		expect(closeToast).not.toHaveBeenCalled();

		await rerender({ run: 2 });
		expect(closeToast).toHaveBeenCalledOnce();
		await hostKnows();
		const next = await opensWithPort(screen.getByTitle<HTMLIFrameElement>(MODULE_ID));
		await vi.waitFor(() => expect(next.received).toHaveLength(1));

		await rerender({ run: null, instanceId: null });
		showsToast(next.port, 'Too late');
		await new Promise((resolve) => setTimeout(resolve, 20));
		expect(showToast).toHaveBeenCalledOnce();
	});

	it('disconnects a module that takes its frame to the page of another one', async () => {
		const { frame, closeToast, showToast } = await renderFrame();
		const { port } = await opensWithPort(frame);
		showsToast(port, 'Hello');
		await vi.waitFor(() => expect(showToast).toHaveBeenCalledOnce());

		await says(frame, 'opened', 'com.alice.other');

		expect(closeToast).toHaveBeenCalledOnce();
	});

	describe('next to another one that opens', () => {
		const openFrame = (windowId: string) =>
			render(ModuleFrame, withCanvas(propsOf(windowId, windowId)));
		const shown = () => screen.queryAllByTitle<HTMLIFrameElement>(/^module-/);
		const titles = () => shown().map((frame) => frame.title);

		beforeEach(() => {
			vi.useFakeTimers();
		});

		afterEach(() => {
			vi.useRealTimers();
		});

		it.each(['loaded', 'failed'] as const)('waits until that one has %s', async (event) => {
			openFrame('module-a');
			openFrame('module-b');
			openFrame('module-c');
			await hostKnows();
			expect(titles()).toEqual(['module-a']);
			expect(screen.getAllByText('Loading the module…')).toHaveLength(3);

			await says(shown()[0], 'opened', 'module-a');
			expect(titles()).toEqual(['module-a']);
			await says(shown()[0], event, 'module-a');
			await hostKnows();

			expect(titles()).toEqual(['module-a', 'module-b']);
		});

		it('does not wait for one that is slow, or gone', async () => {
			openFrame('module-a');
			const second = openFrame('module-b');
			const third = openFrame('module-c');
			openFrame('module-d');

			await vi.advanceTimersByTimeAsync(1000);
			expect(titles()).toEqual(['module-a', 'module-b']);

			third.unmount();
			second.unmount();
			await hostKnows();
			expect(titles()).toEqual(['module-a', 'module-d']);
		});

		it('waits for its turn again with each run', async () => {
			const first = openFrame('module-a');
			openFrame('module-b');

			await hostKnows();

			await first.rerender({ run: 2 });
			await hostKnows();

			expect(titles()).toEqual(['module-b']);
			await says(shown()[0], 'loaded', 'module-b');
			await hostKnows();
			expect(titles().sort()).toEqual(['module-a', 'module-b']);
		});
	});

	describe('when the host has to know whose turn it is', () => {
		const open = (windowId: string) => render(ModuleFrame, withCanvas(propsOf(windowId)));
		const told = () => moduleOpening.mock.calls.map(([windowId]) => windowId as string | null);
		const frames = () => screen.queryAllByTitle<HTMLIFrameElement>(MODULE_ID);

		it('hears it before the frame opens, and when none does any more', async () => {
			let answer = () => {};
			moduleOpening.mockReturnValueOnce(new Promise((resolve) => (answer = () => resolve(null))));
			open('jingles-1');
			open('jingles-2');
			await hostKnows();
			expect(told()).toEqual(['jingles-1']);
			expect(frames()).toEqual([]);

			answer();
			await hostKnows();
			expect(frames()).toHaveLength(1);
			await says(frames()[0], 'loaded');
			await hostKnows();
			expect(told()).toEqual(['jingles-1', 'jingles-2']);
			expect(frames()).toHaveLength(2);

			await says(frames()[1], 'loaded');
			await hostKnows();
			expect(told()).toEqual(['jingles-1', 'jingles-2', null]);
		});

		it('opens no frame that is gone by the time the host knows', async () => {
			let answer = () => {};
			moduleOpening.mockReturnValueOnce(new Promise((resolve) => (answer = () => resolve(null))));
			const { rerender } = open('jingles-1');
			await hostKnows();

			await rerender({ run: null });
			answer();
			await hostKnows();

			expect(frames()).toEqual([]);
			expect(told()).toEqual(['jingles-1', null]);
		});

		it('opens the frame as well when the host can not be told', async () => {
			const consoleError = vi.spyOn(console, 'error').mockReturnValue();
			moduleOpening.mockRejectedValueOnce(new Error('gone'));

			open('jingles-1');
			await hostKnows();

			expect(frames()).toHaveLength(1);
			expect(consoleError).toHaveBeenCalledOnce();
		});

		describe('and its answer got lost', () => {
			const hostSaysSo = async () => {
				window.dispatchEvent(new Event('host-updates-lost'));
				await hostKnows();
			};

			beforeEach(() => {
				moduleOpening.mockReturnValueOnce(new Promise(() => {}));
			});

			it('still opens the frame that waits for it', async () => {
				open('jingles-1');
				open('jingles-2');
				await hostKnows();
				expect(frames()).toEqual([]);

				await hostSaysSo();
				expect(told()).toEqual(['jingles-1', 'jingles-1']);
				expect(frames()).toHaveLength(1);

				await says(frames()[0], 'loaded');
				await hostKnows();
				expect(frames()).toHaveLength(2);
			});

			it('opens the next one that comes', async () => {
				moduleOpening.mockReset().mockResolvedValueOnce(null);
				moduleOpening.mockReturnValueOnce(new Promise(() => {})).mockResolvedValue(null);
				open('jingles-1');
				await hostKnows();
				await says(frames()[0], 'loaded');
				await hostKnows();
				expect(told()).toEqual(['jingles-1', null]);

				await hostSaysSo();
				open('jingles-2');
				await hostKnows();

				expect(told()).toEqual(['jingles-1', null, null, 'jingles-2']);
				expect(frames()).toHaveLength(2);
			});
		});
	});

	describe('when the host asks how it does', () => {
		/** The host asks this many times, a second apart. */
		function askTimes(times: number) {
			let states: ReturnType<typeof modulePageStates> = {};
			for (let i = 0; i < times; i++) {
				vi.advanceTimersByTime(1000);
				states = modulePageStates();
			}
			return states;
		}

		beforeEach(() => {
			vi.useFakeTimers();
		});

		afterEach(() => {
			vi.useRealTimers();
		});

		it('is alive as long as there is no page in it that can answer', async () => {
			const { frame } = await renderFrame();
			expect(askTimes(20)).toEqual({ 'jingles-1': 'alive' });

			await fireEvent.load(frame);

			expect(askTimes(20)).toEqual({ 'jingles-1': 'alive' });
		});

		it('hangs when its page leaves the question open a few times in a row', async () => {
			const { frame } = await renderFrame();
			await says(frame, 'opened');
			await says(frame, 'loaded');
			const postMessage = vi.spyOn(frame.contentWindow!, 'postMessage');

			expect(askTimes(MOST_UNANSWERED)).toEqual({ 'jingles-1': 'alive' });
			expect(postMessage).toHaveBeenCalledWith(ARE_YOU_THERE, '*');
			await says(frame, 'here');
			expect(askTimes(MOST_UNANSWERED)).toEqual({ 'jingles-1': 'alive' });

			expect(askTimes(1)).toEqual({ 'jingles-1': 'hung' });
			expect(isShown(frame)).toBe(true);
		});

		// After the page of the app was held up itself, the questions of the host come all at once.
		it('gets the time to answer', async () => {
			const { frame } = await renderFrame();
			await says(frame, 'opened');
			await says(frame, 'loaded');
			vi.advanceTimersByTime(60_000);

			for (let i = 0; i < 60; i++) {
				expect(modulePageStates()).toEqual({ 'jingles-1': 'alive' });
			}
		});

		it('starts over with each run, and is out once it is closed', async () => {
			const { frame, rerender, unmount } = await renderFrame();
			await says(frame, 'opened');
			await says(frame, 'loaded');
			expect(askTimes(20)).toEqual({ 'jingles-1': 'hung' });

			await rerender({ run: 2 });
			await hostKnows();
			expect(askTimes(1)).toEqual({ 'jingles-1': 'alive' });

			await rerender({ run: null });
			expect(askTimes(1)).toEqual({});
			await rerender({ run: 3 });
			await hostKnows();
			unmount();
			expect(askTimes(1)).toEqual({});
		});
	});
});
