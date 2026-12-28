import { clearMocks, mockConvertFileSrc } from '@tauri-apps/api/mocks';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { PageMessage } from '../module-page/page-message';
import { overwriteGetLocale } from '../paraglide/runtime.js';
import ModuleFrame from './ModuleFrame.svelte';

const MODULE_ID = 'com.alice.jingles';
const FAILURE = "This module can't be loaded.";

function renderFrame({ resizable = false } = {}) {
	const { container } = render(ModuleFrame, { moduleId: MODULE_ID, run: 1, resizable });
	return { container, frame: screen.getByTitle<HTMLIFrameElement>(MODULE_ID) };
}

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
});
