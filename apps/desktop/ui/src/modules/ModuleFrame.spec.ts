import { clearMocks, mockConvertFileSrc } from '@tauri-apps/api/mocks';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ARE_YOU_THERE, type PageMessage } from '../module-page/page-message';
import { overwriteGetLocale } from '../paraglide/runtime.js';
import { modulePageStates, MOST_UNANSWERED } from './module-pages';
import ModuleFrame from './ModuleFrame.svelte';

const MODULE_ID = 'com.alice.jingles';
const FAILURE = "This module can't be loaded.";

function renderFrame({ resizable = false } = {}) {
	const { container, rerender, unmount } = render(ModuleFrame, {
		windowId: 'jingles-1',
		moduleId: MODULE_ID,
		run: 1,
		resizable
	});
	return { container, rerender, unmount, frame: screen.getByTitle<HTMLIFrameElement>(MODULE_ID) };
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
		// First: when a frame goes, the next one opens.
		cleanup();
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

	describe('next to another one that opens', () => {
		const openFrame = (windowId: string) =>
			render(ModuleFrame, { windowId, moduleId: windowId, run: 1 });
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
			expect(titles()).toEqual(['module-a']);
			expect(screen.getAllByText('Loading the module…')).toHaveLength(3);

			await says(shown()[0], 'opened', 'module-a');
			expect(titles()).toEqual(['module-a']);
			await says(shown()[0], event, 'module-a');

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
			await tick();
			expect(titles()).toEqual(['module-a', 'module-d']);
		});

		it('waits for its turn again with each run', async () => {
			const first = openFrame('module-a');
			openFrame('module-b');

			await first.rerender({ run: 2 });

			expect(titles()).toEqual(['module-b']);
			await says(shown()[0], 'loaded', 'module-b');
			expect(titles().sort()).toEqual(['module-a', 'module-b']);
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
			const { frame } = renderFrame();
			expect(askTimes(20)).toEqual({ 'jingles-1': 'alive' });

			await fireEvent.load(frame);

			expect(askTimes(20)).toEqual({ 'jingles-1': 'alive' });
		});

		it('hangs when its page leaves the question open a few times in a row', async () => {
			const { frame } = renderFrame();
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
			const { frame } = renderFrame();
			await says(frame, 'opened');
			await says(frame, 'loaded');
			vi.advanceTimersByTime(60_000);

			for (let i = 0; i < 60; i++) {
				expect(modulePageStates()).toEqual({ 'jingles-1': 'alive' });
			}
		});

		it('starts over with each run, and is out once it is closed', async () => {
			const { frame, rerender, unmount } = renderFrame();
			await says(frame, 'opened');
			await says(frame, 'loaded');
			expect(askTimes(20)).toEqual({ 'jingles-1': 'hung' });

			await rerender({ run: 2 });
			expect(askTimes(1)).toEqual({ 'jingles-1': 'alive' });

			await rerender({ run: null });
			expect(askTimes(1)).toEqual({});
			await rerender({ run: 3 });
			unmount();
			expect(askTimes(1)).toEqual({});
		});
	});
});
