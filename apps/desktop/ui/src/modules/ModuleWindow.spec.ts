import { clearMocks, mockConvertFileSrc, mockIPC } from '@tauri-apps/api/mocks';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ModuleState, StopReason, StoreUpdate } from '../lib/bindings';
import { HostStore } from '../lib/store.svelte';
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
		const full = { moduleId: MODULE_ID, available: false, stopReason: null, ...state };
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
