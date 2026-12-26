import { clearMocks, mockConvertFileSrc } from '@tauri-apps/api/mocks';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { SvelteMap } from 'svelte/reactivity';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { HostStore } from '../lib/store.svelte';
import { METER_CANVAS, MeterCanvas } from '../meters/meter-canvas';
import type { PageMessage } from '../module-page/page-message';
import type { HostMessage } from '../module-page/port-messages';
import { overwriteGetLocale } from '../paraglide/runtime.js';
import ModuleFrame from './ModuleFrame.svelte';

const MODULE_ID = 'com.alice.jingles';
const FAILURE = "This module can't be loaded.";

function renderFrame({ resizable = false } = {}) {
	const showToast = vi.fn(() => closeToast);
	const closeToast = vi.fn();
	const meterCanvas = new MeterCanvas();
	const { container, rerender } = render(ModuleFrame, {
		props: {
			windowId: 'jingles-1',
			moduleId: MODULE_ID,
			run: 1,
			instanceId: 'jingles-1',
			store: new HostStore(),
			showToast,
			resizable
		},
		context: new Map([[METER_CANVAS, meterCanvas]])
	});
	const frame = screen.getByTitle<HTMLIFrameElement>(MODULE_ID);
	return { container, rerender, frame, showToast, closeToast, meterCanvas };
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

const isShown = (frame: HTMLIFrameElement) => !frame.classList.contains('invisible');

describe('ModuleFrame', () => {
	beforeEach(() => mockConvertFileSrc('linux'));

	afterEach(() => {
		clearMocks();
		overwriteGetLocale(() => 'en');
		vi.restoreAllMocks();
	});

	it('opens the page of the module, in a sandbox without an origin', () => {
		const { frame } = renderFrame();

		expect(frame.src).toBe('streamline-module://localhost/com.alice.jingles/');
		expect(frame.getAttribute('sandbox')).toBe('allow-scripts allow-forms');
		expect(frame).not.toHaveAttribute('allow');
	});

	it('finds the page where Windows has it', () => {
		mockConvertFileSrc('windows');

		const { frame } = renderFrame();

		expect(frame.src).toBe('http://streamline-module.localhost/com.alice.jingles/');
	});

	it('has the meters of the module drawn once its page shows', async () => {
		const { frame, meterCanvas } = renderFrame();
		const layOut = vi.spyOn(meterCanvas, 'layOut');

		await says(frame, 'opened');
		expect(layOut).not.toHaveBeenCalled();
		await says(frame, 'loaded');

		expect(layOut).toHaveBeenCalledOnce();
	});

	it('shows the module once it has loaded, and until then that it is loading', async () => {
		const { frame } = renderFrame();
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
		const { frame } = renderFrame();

		await says(frame, 'opened');
		await says(frame, 'failed');

		expect(isShown(frame)).toBe(false);
		expect(screen.getByRole('status')).toHaveTextContent('Deze module kan niet worden geladen.');
	});

	it('says so when there is no page for the module', async () => {
		const { frame } = renderFrame();

		await fireEvent.load(frame);

		expect(isShown(frame)).toBe(false);
		expect(screen.getByRole('status')).toHaveTextContent(FAILURE);
	});

	it('takes the word of a page that comes after the frame has loaded', async () => {
		const { frame } = renderFrame();

		await fireEvent.load(frame);
		await says(frame, 'opened');
		expect(screen.getByRole('status')).toHaveTextContent('Loading the module…');
		await says(frame, 'loaded');

		expect(isShown(frame)).toBe(true);
	});

	// A link that the sandbox blocks gives one as well.
	it('keeps showing the module when its frame loads again', async () => {
		const { frame } = renderFrame();
		await says(frame, 'opened');
		await says(frame, 'loaded');

		await fireEvent.load(frame);

		expect(isShown(frame)).toBe(true);
	});

	it('throws the page of another module out', async () => {
		const { frame } = renderFrame();
		await says(frame, 'opened');
		await says(frame, 'loaded');

		await says(frame, 'opened', 'com.alice.other');

		expect(screen.queryByTitle(MODULE_ID)).not.toBeInTheDocument();
		expect(screen.getByRole('status')).toHaveTextContent(FAILURE);
	});

	it('listens to nobody but its own frame', async () => {
		const { frame } = renderFrame();

		await receive(window, { moduleId: MODULE_ID, event: 'loaded' });
		await receive(null, { moduleId: MODULE_ID, event: 'loaded' });
		await receive(frame.contentWindow, 'loaded');

		expect(isShown(frame)).toBe(false);
	});

	it('has the focus like any other control once the user works in the module', async () => {
		const { container, frame } = renderFrame();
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
	});

	describe('in the settings dialog', () => {
		function renderInSettings() {
			const values = new SvelteMap([['fade', 3]]);
			const pageSettings = {
				get values() {
					return Object.fromEntries(values);
				},
				save: vi.fn(async () => null),
				setUnsaved: vi.fn()
			};
			const { rerender } = render(ModuleFrame, {
				windowId: MODULE_ID,
				moduleId: MODULE_ID,
				run: 1,
				instanceId: MODULE_ID,
				store: new HostStore(),
				settings: pageSettings
			});
			const frame = screen.getByTitle<HTMLIFrameElement>(`${MODULE_ID}: Settings`);
			return { frame, values, pageSettings, rerender };
		}

		it('opens the page for the settings in the same sandbox, without a meter canvas', async () => {
			const { frame } = renderInSettings();

			expect(frame.src).toBe('streamline-module://localhost/com.alice.jingles/settings');
			expect(frame.getAttribute('sandbox')).toBe('allow-scripts allow-forms');
			await says(frame, 'opened');
			await says(frame, 'loaded');
			expect(isShown(frame)).toBe(true);
		});

		it('gives the page the values, and again when they change', async () => {
			const { frame, values } = renderInSettings();
			const { received } = await opensWithPort(frame);
			await vi.waitFor(() => expect(received).toHaveLength(1));
			expect(received[0]).toMatchObject({ kind: 'connected', settings: { fade: 3 } });

			values.set('fade', 4);

			await vi.waitFor(() => expect(received).toHaveLength(2));
			expect(received[1]).toEqual({ kind: 'settingsChanged', values: { fade: 4 } });
		});

		it('has nothing unsaved any more once the page is gone', async () => {
			const { frame, pageSettings, rerender } = renderInSettings();
			const { port } = await opensWithPort(frame);
			port.postMessage(JSON.stringify({ id: 1, kind: 'setUnsaved', unsaved: true }));
			await vi.waitFor(() => expect(pageSettings.setUnsaved).toHaveBeenLastCalledWith(true));

			await rerender({ run: null });

			expect(pageSettings.setUnsaved).toHaveBeenLastCalledWith(false);
		});

		it('passes Escape on to the dialog, only from a page with the focus', async () => {
			const { frame } = renderInSettings();
			const onkeydown = vi.fn<(event: KeyboardEvent) => void>();
			window.addEventListener('keydown', onkeydown);

			await says(frame, 'escaped');
			expect(onkeydown).not.toHaveBeenCalled();
			vi.spyOn(document, 'activeElement', 'get').mockReturnValue(frame);
			await says(frame, 'escaped');

			window.removeEventListener('keydown', onkeydown);
			expect(onkeydown.mock.calls.map(([{ key }]) => key)).toEqual(['Escape']);
		});
	});

	it('keeps an Escape in a window to itself', async () => {
		const { frame } = renderFrame();
		const onkeydown = vi.fn();
		window.addEventListener('keydown', onkeydown);
		vi.spyOn(document, 'activeElement', 'get').mockReturnValue(frame);

		await says(frame, 'escaped');

		window.removeEventListener('keydown', onkeydown);
		expect(onkeydown).not.toHaveBeenCalled();
	});

	// It would take the moves of the pointer from the window that the user drags over it.
	it.each(['pointerup', 'pointercancel'])(
		'leaves the pointer alone from a press in the app until a %s',
		async (end) => {
			const { frame } = renderFrame();
			const takesPointer = () => !frame.classList.contains('pointer-events-none');
			expect(takesPointer()).toBe(true);

			await fireEvent(document.body, new MouseEvent('pointerdown', { bubbles: true }));
			expect(takesPointer()).toBe(false);

			await fireEvent(document.body, new MouseEvent(end, { bubbles: true }));
			expect(takesPointer()).toBe(true);
		}
	);

	it('leaves the edges of a window that can be resized to that window', () => {
		const { container } = renderFrame({ resizable: true });

		expect(container.querySelectorAll('[data-resize-edge]')).toHaveLength(3);
	});

	it('keeps the whole of a window that the system resizes', () => {
		const { container } = renderFrame();

		expect(container.querySelector('[data-resize-edge]')).toBeNull();
	});

	it('connects the page of the module, for as long as its run lasts', async () => {
		const { frame, rerender, showToast, closeToast } = renderFrame();

		const { port, received } = await opensWithPort(frame);
		showsToast(port, 'Hello');

		await vi.waitFor(() => expect(showToast).toHaveBeenCalledOnce());
		expect(received).toEqual([expect.objectContaining({ instanceId: 'jingles-1' })]);
		expect(closeToast).not.toHaveBeenCalled();

		await rerender({ run: 2 });
		expect(closeToast).toHaveBeenCalledOnce();
		const next = await opensWithPort(screen.getByTitle<HTMLIFrameElement>(MODULE_ID));
		await vi.waitFor(() => expect(next.received).toHaveLength(1));

		await rerender({ run: null, instanceId: null });
		showsToast(next.port, 'Too late');
		await new Promise((resolve) => setTimeout(resolve, 20));
		expect(showToast).toHaveBeenCalledOnce();
	});

	it('disconnects a module that takes its frame to the page of another one', async () => {
		const { frame, closeToast, showToast } = renderFrame();
		const { port } = await opensWithPort(frame);
		showsToast(port, 'Hello');
		await vi.waitFor(() => expect(showToast).toHaveBeenCalledOnce());

		await says(frame, 'opened', 'com.alice.other');

		expect(closeToast).toHaveBeenCalledOnce();
	});
});
