import { clearMocks, mockConvertFileSrc, mockIPC } from '@tauri-apps/api/mocks';
import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ModuleState, StopReason, StoreUpdate } from '../lib/bindings';
import { HostStore } from '../lib/store.svelte';
import { METER_CANVAS, MeterCanvas } from '../meters/meter-canvas';
import type { PageMessage } from '../module-page/page-message';
import type { HostMessage, PageRequest } from '../module-page/port-messages';
import { overwriteGetLocale } from '../paraglide/runtime.js';
import type { PageSettings } from '../windows/window-settings';
import ModuleWindow from './ModuleWindow.svelte';

const { moduleLoadAgain, moduleOpening, pluginInstallPick, storeAck, storeSubscribe } = vi.hoisted(
	() => ({
		pluginInstallPick: vi.fn(async () => null),
		moduleLoadAgain: vi.fn(),
		moduleOpening: vi.fn(),
		storeAck: vi.fn(),
		storeSubscribe: vi.fn()
	})
);

vi.mock('../lib/bindings', () => ({
	commands: { moduleLoadAgain, moduleOpening, pluginInstallPick, storeAck, storeSubscribe }
}));

const MODULE_ID = 'com.alice.jingles';

async function renderWindow(
	first: Partial<ModuleState> = {},
	settings?: PageSettings,
	onremove?: () => void
) {
	const store = new HostStore();
	await store.connect();
	const { onmessage } = storeSubscribe.mock.calls[0][0] as {
		onmessage: (update: StoreUpdate) => void;
	};
	const becomes = async (state: Partial<ModuleState>) => {
		const entry = { instance: 'jingles-1', interface: 'streamline:module@1' };
		const isRunning = state.status === 'running';
		const full = {
			moduleId: MODULE_ID,
			available: false,
			stopReason: null,
			interface: null,
			otherModule: null,
			run: isRunning ? 1 : null,
			instanceId: isRunning ? 'jingles-1' : null,
			name: null,
			...state
		};
		onmessage({
			messages: [{ kind: 'snapshot', epoch: 1, seq: 0, entries: [{ ...entry, state: full }] }],
			live: []
		} as unknown as StoreUpdate);
		// The frame opens once the host knows of it.
		for (let i = 0; i < 10; i++) await tick();
	};
	const goes = async () => {
		const removed = { kind: 'removed', epoch: 1, seq: 1, instance: 'jingles-1' };
		onmessage({
			messages: [{ ...removed, interface: 'streamline:module@1' }],
			live: []
		} as unknown as StoreUpdate);
		for (let i = 0; i < 10; i++) await tick();
	};
	await becomes(first);
	const { container } = render(ModuleWindow, {
		props: {
			windowId: 'jingles-1',
			moduleId: MODULE_ID,
			store,
			showToast: () => () => {},
			settings,
			onremove,
			resizable: true
		},
		context: new Map([[METER_CANVAS, new MeterCanvas()]])
	});
	for (let i = 0; i < 10; i++) await tick();
	return { container, becomes, goes };
}

const frame = () => screen.queryByTitle(MODULE_ID);
const loadAgain = () => screen.queryByRole('button', { name: 'Load again' });
const crashed: Partial<ModuleState> = { status: 'stopped', stopReason: 'crashed' };

describe('ModuleWindow', () => {
	beforeEach(() => {
		mockIPC(() => undefined);
		mockConvertFileSrc('linux');
		moduleLoadAgain.mockReset().mockResolvedValue(null);
		moduleOpening.mockReset().mockResolvedValue(null);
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

	it('keeps its page or its message when the module goes, as the window is there a little longer', async () => {
		const { becomes, goes } = await renderWindow({ status: 'running', available: true });
		const page = frame();
		expect(page).toBeInTheDocument();
		await goes();
		expect(frame()).toBe(page);

		await becomes(crashed);
		await goes();
		expect(screen.getByRole('status')).toHaveTextContent('This module crashed and has stopped.');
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

	it.each<StopReason>([
		'crashed',
		'hung',
		'changed',
		'failed',
		'untested',
		'notInstalled',
		'interfaceMissing',
		'interfaceClash',
		'appTooOld'
	])('has its own room for "%s" in the settings dialog, above the form', async (stopReason) => {
		const settings = {
			values: {},
			save: async () => null,
			setUnsaved: () => {},
			setMissing: () => {},
			focusPage: () => {},
			close: () => {}
		};
		const names = { interface: 'com.alice:playlist@1', otherModule: 'com.bob.playlist' };

		await renderWindow({ status: 'stopped', stopReason, ...names }, settings);

		expect(screen.getByRole('status').closest('.absolute')).toBeNull();
	});

	it('tells the settings dialog when the module is stopped, and when it runs again', async () => {
		const setMissing = vi.fn();
		const settings = {
			values: {},
			save: async () => null,
			setUnsaved: () => {},
			setMissing,
			focusPage: () => {},
			close: () => {}
		};
		const { becomes } = await renderWindow({ status: 'running', available: true }, settings);
		expect(setMissing).toHaveBeenLastCalledWith(false);

		await becomes(crashed);
		expect(setMissing).toHaveBeenLastCalledWith(true);

		await becomes({ status: 'running', available: true });
		expect(setMissing).toHaveBeenLastCalledWith(false);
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
		['flooded', 'This module asked for more than Streamline can handle, so it was stopped.'],
		[
			'suspected',
			"One of your modules made Streamline hang or used too much memory. It isn't clear which one, so this one was stopped too."
		],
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

	it.each<StopReason>(['crashed', 'changed', 'failed', 'interfaceMissing', 'appTooOld'])(
		'has a button to remove a plugin that does not run: %s',
		async (stopReason) => {
			const onremove = vi.fn();
			await renderWindow({ status: 'stopped', stopReason }, undefined, onremove);

			await fireEvent.click(screen.getByRole('button', { name: 'Remove plugin…' }));

			expect(onremove).toHaveBeenCalledOnce();
		}
	);

	it('has no such button for a plugin that is gone or that runs', async () => {
		const { becomes } = await renderWindow(missing, undefined, vi.fn());
		const remove = () => screen.queryByRole('button', { name: 'Remove plugin…' });

		expect(remove()).not.toBeInTheDocument();
		await becomes({ status: 'running' });
		expect(remove()).not.toBeInTheDocument();
	});

	const missing: Partial<ModuleState> = {
		status: 'stopped',
		stopReason: 'notInstalled',
		name: { en: 'Jingles', nl: 'Deuntjes' }
	};

	it('keeps a placeholder for a module that is not installed, with its name and id', async () => {
		await renderWindow(missing);

		const placeholder = screen.getByRole('status');
		expect(placeholder).toHaveTextContent("This module isn't installed.");
		expect(screen.getByText('Jingles')).toBeInTheDocument();
		expect(screen.getByText(MODULE_ID)).toBeInTheDocument();
		expect(placeholder).toContainElement(screen.getByText(MODULE_ID));
		await fireEvent.click(screen.getByRole('button', { name: 'Install plugin…' }));
		expect(pluginInstallPick).toHaveBeenCalledOnce();
		expect(frame()).not.toBeInTheDocument();
	});

	it('shows the name of such a module in the language of the app', async () => {
		overwriteGetLocale(() => 'nl');
		await renderWindow(missing);

		expect(screen.getByRole('status')).toHaveTextContent('Deze module is niet geïnstalleerd.');
		expect(screen.getByText('Deuntjes')).toBeInTheDocument();
	});

	it('shows the English name when the module has none in the language of the app', async () => {
		overwriteGetLocale(() => 'nl');
		await renderWindow({ ...missing, name: { en: 'Jingles' } });

		expect(screen.getByText('Jingles')).toBeInTheDocument();
	});

	it('shows the id alone for a module whose name was never read', async () => {
		await renderWindow({ ...missing, name: null });

		expect(screen.getByRole('status')).toHaveTextContent(
			`This module isn't installed. ${MODULE_ID}`
		);
	});

	it('can be reached with the keyboard, to scroll it in a small window', async () => {
		await renderWindow(missing);

		const placeholder = screen.getByRole('group', { name: "This module isn't installed." });
		placeholder.focus();

		expect(placeholder).toHaveFocus();
	});

	it('runs the module in the same window once it is installed again', async () => {
		const { becomes } = await renderWindow(missing);

		await becomes({ status: 'running', available: true });

		expect(frame()).toBeInTheDocument();
		expect(screen.queryByText(MODULE_ID)).not.toBeInTheDocument();
		expect(screen.queryByRole('group')).not.toBeInTheDocument();
	});

	it.each<[Partial<ModuleState>, string]>([
		[
			{ stopReason: 'interfaceMissing', interface: 'com.alice:playlist@1' },
			'This module needs a module that offers com.alice:playlist@1. There is none now that can run. This module starts by itself once there is one.'
		],
		[
			{
				stopReason: 'interfaceClash',
				interface: 'com.alice:playlist@1',
				otherModule: 'com.alice.setlist'
			},
			"This module can't run next to com.alice.setlist: they have different versions of com.alice:playlist@1."
		],
		[
			{ stopReason: 'appTooOld', interface: 'streamline:deck@2' },
			"This module needs streamline:deck@2. This version of Streamline doesn't have it, a newer one may."
		]
	])('keeps a placeholder without "Load again" when that is no use: %o', async (state, message) => {
		const { becomes } = await renderWindow({ status: 'stopped', ...state });

		const placeholder = screen.getByRole('group', { name: message });
		expect(within(placeholder).getByRole('status')).toHaveTextContent(message);
		expect(screen.queryByRole('button')).not.toBeInTheDocument();
		expect(frame()).not.toBeInTheDocument();

		await becomes({ status: 'running', available: true });
		expect(frame()).toBeInTheDocument();
		expect(screen.queryByRole('group')).not.toBeInTheDocument();
	});

	describe('and the dialogs that the module opens', () => {
		const running: Partial<ModuleState> = {
			status: 'running',
			available: true,
			name: { en: 'Jingles', nl: 'Deuntjes' }
		};
		const question = {
			title: 'Delete',
			text: 'Delete "Intro"?',
			confirm: 'Delete',
			cancel: 'Keep'
		};

		/** The name of the module can be in another direction than its title. */
		const titled = (title: string) => `\u{2068}Jingles\u{2069}: ${title}`;

		beforeEach(() => vi.spyOn(document, 'hasFocus').mockReturnValue(true));

		afterEach(() => vi.restoreAllMocks());

		async function loaded(page: HTMLIFrameElement) {
			const data: PageMessage = { moduleId: MODULE_ID, event: 'loaded' };
			window.dispatchEvent(new MessageEvent('message', { source: page.contentWindow, data }));
			await tick();
		}

		/** The page in the frame opens, asks for this, and hears what comes of it. */
		async function pageAsks(frameElement: HTMLElement | null, request: PageRequest) {
			const { port1, port2 } = new MessageChannel();
			const received: HostMessage[] = [];
			port1.onmessage = ({ data }) => received.push(data);
			window.dispatchEvent(
				new MessageEvent('message', {
					source: (frameElement as HTMLIFrameElement).contentWindow,
					data: { moduleId: MODULE_ID, event: 'opened' } satisfies PageMessage,
					ports: [port2]
				})
			);
			port1.postMessage(JSON.stringify(request));
			await vi.waitFor(() => expect(received).not.toHaveLength(0));
			await tick();
			return received;
		}

		it('asks the question of the module under its name, and gives the answer', async () => {
			await renderWindow(running);
			const received = await pageAsks(frame(), { id: 1, kind: 'ask', question });

			const dialog = await screen.findByRole('dialog', { name: titled('Delete') });
			expect(dialog).toHaveTextContent('Delete "Intro"?');
			expect(dialog).toHaveTextContent(MODULE_ID);
			expect(within(dialog).getByRole('button', { name: 'Keep' })).toHaveFocus();
			await fireEvent.click(within(dialog).getByRole('button', { name: 'Delete' }));

			expect(dialog).not.toBeInTheDocument();
			await vi.waitFor(() =>
				expect(received).toContainEqual({ kind: 'answered', id: 1, value: true })
			);
		});

		it('shows the texts of the module as they are', async () => {
			overwriteGetLocale(() => 'nl');
			await renderWindow(running);
			const text = '<img src=x> <b>Streamline</b>';
			await pageAsks(frame(), {
				id: 1,
				kind: 'ask',
				question: { ...question, title: undefined, text }
			});

			const dialog = await screen.findByRole('dialog', { name: '\u{2068}Deuntjes\u{2069}' });
			expect(within(dialog).getByText(text)).toBeInTheDocument();
			expect(dialog.querySelector('img, b')).toBeNull();
		});

		it('opens the page of the module for a dialog, in the size that it asked for', async () => {
			await renderWindow(running);
			await loaded(frame() as HTMLIFrameElement);
			const dialog = { title: 'Rename', width: 320, height: 160, value: 'Intro' };
			const received = await pageAsks(frame(), { id: 1, kind: 'openDialog', dialog });

			expect(await screen.findByRole('dialog', { name: titled('Rename') })).toHaveStyle({
				width: '354px'
			});
			expect(screen.getByRole('group', { name: titled('Rename') })).toHaveStyle({
				height: '160px'
			});
			const page = await screen.findByTitle(`${MODULE_ID}: Rename`);
			expect(page).toHaveAttribute('src', expect.stringMatching(/\/com\.alice\.jingles\/dialog$/));
			expect(page).toHaveAttribute('sandbox', 'allow-scripts allow-forms');
			const ofDialog = await pageAsks(page, { id: 5, kind: 'closeDialog', answer: 'Outro' });

			expect(ofDialog[0]).toMatchObject({ kind: 'connected', dialog: { value: 'Intro' } });
			await vi.waitFor(() =>
				expect(received).toContainEqual({ kind: 'answered', id: 1, value: 'Outro' })
			);
			await vi.waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument());
		});

		it('gives the keyboard to the page, but not to one that comes right after a question', async () => {
			await renderWindow(running);
			await loaded(frame() as HTMLIFrameElement);
			const dialog = { title: 'Rename', width: 320, height: 160 };
			const pageArea = () => screen.findByRole('group', { name: titled('Rename') });
			const page = () => screen.findByTitle<HTMLIFrameElement>(`${MODULE_ID}: Rename`);

			await pageAsks(frame(), { id: 1, kind: 'openDialog', dialog });
			expect(await pageArea()).toHaveFocus();
			await loaded(await page());
			expect(await page()).toHaveFocus();
			await fireEvent.click(screen.getByRole('button', { name: 'Close' }));

			const later = Date.now() + 5000;
			vi.spyOn(Date, 'now').mockReturnValue(later);
			await pageAsks(frame(), { id: 2, kind: 'ask', question });
			await fireEvent.click(await screen.findByRole('button', { name: 'Delete' }));
			await pageAsks(frame(), { id: 3, kind: 'openDialog', dialog });
			expect(await pageArea()).toHaveFocus();
			await loaded(await page());

			expect(await pageArea()).toHaveFocus();
		});

		it.each<[string, Partial<ModuleState>]>([
			['crashes', crashed],
			['stops', { status: 'starting' }],
			['runs again', { ...running, run: 2 }]
		])('closes them when the module %s', async (_what, state) => {
			const { becomes } = await renderWindow(running);
			await pageAsks(frame(), { id: 1, kind: 'openDialog', dialog: { width: 320, height: 160 } });
			expect(await screen.findByRole('dialog')).toBeInTheDocument();

			await becomes(state);

			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
		});
	});

	it('speaks the language of the app', async () => {
		overwriteGetLocale(() => 'nl');
		await renderWindow(crashed);

		expect(screen.getByRole('status')).toHaveTextContent('Deze module is gecrasht en gestopt.');
		expect(screen.getByRole('button', { name: 'Opnieuw laden' })).toBeInTheDocument();
	});
});
