import { clearMocks, mockConvertFileSrc, mockIPC } from '@tauri-apps/api/mocks';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ModuleState, StopReason, StoreUpdate } from '../lib/bindings';
import { HostStore } from '../lib/store.svelte';
import type { PageMessage } from '../module-page/page-message';
import { overwriteGetLocale } from '../paraglide/runtime.js';
import ModuleWindow from './ModuleWindow.svelte';

const { moduleLoadAgain, storeAck, storeSubscribe } = vi.hoisted(() => ({
	moduleLoadAgain: vi.fn(),
	storeAck: vi.fn(),
	storeSubscribe: vi.fn()
}));

vi.mock('../lib/bindings', () => ({ commands: { moduleLoadAgain, storeAck, storeSubscribe } }));

const MODULE_ID = 'com.alice.jingles';

async function renderWindow(first: Partial<ModuleState> = {}) {
	const store = new HostStore();
	await store.connect();
	const { onmessage } = storeSubscribe.mock.calls[0][0] as {
		onmessage: (update: StoreUpdate) => void;
	};
	const becomes = async (state: Partial<ModuleState>) => {
		const entry = { instance: 'jingles-1', interface: 'streamline:module@1' };
		const run = state.status === 'running' ? 1 : null;
		const full = { moduleId: MODULE_ID, available: false, stopReason: null, run, ...state };
		onmessage({
			messages: [{ kind: 'snapshot', epoch: 1, seq: 0, entries: [{ ...entry, state: full }] }],
			live: []
		} as unknown as StoreUpdate);
		await tick();
	};
	await becomes(first);
	const { container } = render(ModuleWindow, {
		windowId: 'jingles-1',
		moduleId: MODULE_ID,
		store,
		resizable: true
	});
	return { container, becomes };
}

const frame = () => screen.queryByTitle(MODULE_ID);
const loadAgain = () => screen.queryByRole('button', { name: 'Load again' });
const crashed: Partial<ModuleState> = { status: 'stopped', stopReason: 'crashed' };

describe('ModuleWindow', () => {
	beforeEach(() => {
		mockIPC(() => undefined);
		mockConvertFileSrc('linux');
		moduleLoadAgain.mockReset().mockResolvedValue(null);
		storeAck.mockReset().mockResolvedValue(null);
		storeSubscribe.mockReset().mockResolvedValue(null);
	});

	afterEach(() => {
		clearMocks();
		overwriteGetLocale(() => 'en');
	});

	it('opens the page of the module once it runs, and says until then that it is loading', async () => {
		const { container, becomes } = await renderWindow({ status: 'starting' });
		expect(frame()).not.toBeInTheDocument();
		const loading = screen.getByText('Loading the module…');
		expect(container.querySelector('[data-resize-edge]')).toBeInTheDocument();

		await becomes({ status: 'running', available: true });

		expect(frame()).toBeInTheDocument();
		expect(screen.getByText('Loading the module…')).toBe(loading);
	});

	it('closes the page of a module that crashed, and loads it again when the user says so', async () => {
		const { becomes } = await renderWindow({ status: 'running', available: true });
		expect(loadAgain()).not.toBeInTheDocument();

		await becomes(crashed);
		expect(frame()).not.toBeInTheDocument();
		expect(screen.getByRole('status')).toHaveTextContent('This module crashed and has stopped.');
		await fireEvent.click(loadAgain() as HTMLElement);
		expect(moduleLoadAgain).toHaveBeenCalledExactlyOnceWith('jingles-1');

		await becomes({ status: 'starting' });
		expect(loadAgain()).not.toBeInTheDocument();
		await becomes({ status: 'running', available: true });
		expect(frame()).toBeInTheDocument();
	});

	/** What the page of the module in the frame says to the window around it. */
	const says = async (event: PageMessage['event'], moduleId = MODULE_ID) => {
		const source = (frame() as HTMLIFrameElement).contentWindow;
		window.dispatchEvent(new MessageEvent('message', { source, data: { moduleId, event } }));
		await tick();
	};

	/** With and without the state in between, which the app skips when both come in one update. */
	describe.each([true, false])('that runs again, after a start it saw: %s', (sawTheStart) => {
		const runsAgain = async (becomes: Awaited<ReturnType<typeof renderWindow>>['becomes']) => {
			if (sawTheStart) await becomes({ status: 'starting' });
			await becomes({ status: 'running', available: true, run: 2 });
		};

		it('opens the page again, and says that it is loading', async () => {
			const { becomes } = await renderWindow({ status: 'running', available: true });
			const first = frame();
			await says('opened');
			await says('loaded');
			expect(first).not.toHaveClass('invisible');

			await runsAgain(becomes);

			expect(frame()).toBeInTheDocument();
			expect(frame()).not.toBe(first);
			expect(frame()).toHaveClass('invisible');
			expect(screen.getByText('Loading the module…')).toBeInTheDocument();
		});

		it('says so when the new page does not open', async () => {
			const { becomes } = await renderWindow({ status: 'running', available: true });
			await says('opened');
			await says('loaded');

			await runsAgain(becomes);
			await fireEvent.load(frame() as HTMLElement);

			expect(screen.getByRole('status')).toHaveTextContent("This module can't be loaded.");
		});

		it('gets a frame again after it had taken the page of another module', async () => {
			const { becomes } = await renderWindow({ status: 'running', available: true });
			await says('opened', 'com.bob.other');
			expect(frame()).not.toBeInTheDocument();

			await runsAgain(becomes);

			expect(frame()).toBeInTheDocument();
			expect(screen.getByText('Loading the module…')).toBeInTheDocument();
		});
	});

	it.each<[StopReason, string]>([
		['hung', 'This module stopped responding, so it was stopped.'],
		[
			'changed',
			"The file of this module isn't the one that was installed, so the module wasn't started."
		],
		['failed', "This module can't be loaded."],
		[
			'untested',
			"This module was never tested with this version of Streamline, and it can't be loaded."
		]
	])('says why a module stopped: %s', async (stopReason, message) => {
		await renderWindow({ status: 'stopped', stopReason });

		expect(screen.getByRole('status')).toHaveTextContent(message);
		expect(loadAgain()).toBeInTheDocument();
	});

	it('has nothing to load again for a module that is not installed', async () => {
		await renderWindow({ status: 'stopped', stopReason: 'notInstalled' });

		expect(screen.getByRole('status')).toHaveTextContent("This module isn't installed.");
		expect(loadAgain()).not.toBeInTheDocument();
	});

	it('speaks the language of the app', async () => {
		overwriteGetLocale(() => 'nl');
		await renderWindow(crashed);

		expect(screen.getByRole('status')).toHaveTextContent('Deze module is gecrasht en gestopt.');
		expect(screen.getByRole('button', { name: 'Opnieuw laden' })).toBeInTheDocument();
	});
});
