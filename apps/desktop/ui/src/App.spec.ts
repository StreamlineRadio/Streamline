import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import {
	afterEach,
	beforeEach,
	describe,
	expect,
	it,
	onTestFinished,
	vi,
	type MockInstance
} from 'vitest';
import App from './App.svelte';
import logoSource from './assets/logo.svg?raw';
import type {
	ModuleInstance,
	ModuleSwitch,
	SettingsForm_Serialize as SettingsForm
} from './lib/bindings';
import { overwriteGetLocale } from './paraglide/runtime.js';
import { WindowModel } from './windows/window-model.svelte';

const {
	appVersion,
	audioHosts,
	layoutActive,
	layoutAddInstance,
	layoutList,
	layoutRemoveInstance,
	layoutRenameInstance,
	layoutSwitch,
	encoderList,
	encoderSave,
	encoderStart,
	dialogAnswer,
	dialogShown,
	toastClose,
	storeSubscribe,
	storeAck,
	settingsSet,
	libraryPage,
	libraryCheck,
	layoutUpdateInstance,
	pluginInstallClose,
	pluginNeededBy,
	pluginRemove,
	windowDefaults,
	windowDefaultsMerge,
	deckSeek,
	deckLoadFile,
	outputTryDelay,
	subscriptions
} = vi.hoisted(() => ({
	appVersion: vi.fn(),
	audioHosts: vi.fn(),
	layoutActive: vi.fn(),
	layoutAddInstance: vi.fn(),
	layoutList: vi.fn(),
	layoutRemoveInstance: vi.fn(async () => null),
	layoutRenameInstance: vi.fn(async (_instanceId: string, title: string) => title),
	layoutSwitch: vi.fn(async () => true),
	encoderList: vi.fn(),
	encoderSave: vi.fn(),
	encoderStart: vi.fn(),
	dialogAnswer: vi.fn(),
	dialogShown: vi.fn(),
	toastClose: vi.fn(),
	storeSubscribe: vi.fn(),
	storeAck: vi.fn(),
	settingsSet: vi.fn(),
	libraryPage: vi.fn(),
	libraryCheck: vi.fn(async () => null),
	layoutUpdateInstance: vi.fn(async () => null),
	pluginInstallClose: vi.fn(async () => null),
	pluginNeededBy: vi.fn(async () => []),
	pluginRemove: vi.fn(async () => null),
	windowDefaults: vi.fn(async () => ({})),
	windowDefaultsMerge: vi.fn(async () => null),
	deckSeek: vi.fn(),
	deckLoadFile: vi.fn(async () => null),
	outputTryDelay: vi.fn(async () => null),
	subscriptions: [] as Array<{ onmessage: (messages: unknown[], live?: unknown[]) => void }[]>
}));

vi.mock('./lib/bindings', () => ({
	commands: {
		appVersion,
		audioHosts,
		layoutActive,
		layoutAddInstance,
		layoutList,
		layoutRemoveInstance,
		layoutRenameInstance,
		layoutSwitch,
		encoderList,
		encoderSave,
		encoderStart,
		dialogAnswer,
		dialogShown,
		toastClose,
		storeSubscribe,
		storeAck,
		settingsSet,
		libraryPage,
		libraryCheck,
		layoutUpdateInstance,
		pluginInstallClose,
		pluginNeededBy,
		pluginRemove,
		windowDefaults,
		windowDefaultsMerge,
		deckSeek,
		deckLoadFile,
		outputTryDelay,
		moduleOpening: () => Promise.resolve(null)
	},
	LONGEST_OUTPUT_DELAY_MS: 500
}));
vi.mock('@fortawesome/svelte-fontawesome', () => ({ FontAwesomeIcon: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({
	Channel: class {
		onmessage: (payload: unknown) => void = () => {};
	},
	convertFileSrc: (path: string, scheme: string) => `${scheme}://localhost/${path}`
}));

const deckLayout = {
	id: 'main',
	name: 'Main',
	isActive: true,
	createdAt: 0,
	updatedAt: 0,
	instances: [
		{
			id: 'deck-a',
			moduleId: 'streamline.deck',
			title: 'A',
			x: 10,
			y: 10,
			width: 300,
			height: 200,
			zIndex: 1,
			minimized: false,
			settingsJson: '{}'
		}
	]
};

const switches = (modules: Record<string, ModuleSwitch>) => ({
	instance: 'host',
	interface: 'streamline:modules@1',
	state: { modules }
});

/** The host always has them in a snapshot. Until the app has them it shows no window. */
function withModuleSwitches(message: unknown) {
	const { kind, entries } = message as { kind: string; entries?: { interface: string }[] };
	if (kind !== 'snapshot' || entries?.some((entry) => entry.interface === 'streamline:modules@1')) {
		return message;
	}
	return { ...(message as object), entries: [...(entries ?? []), switches({})] };
}

describe('App', () => {
	beforeEach(() => {
		appVersion.mockResolvedValue('1.2.3');
		audioHosts.mockResolvedValue(['auto', 'pipewire', 'pulseaudio', 'alsa']);
		layoutActive.mockResolvedValue(null);
		layoutList.mockResolvedValue([]);
		dialogAnswer.mockResolvedValue(true);
		dialogShown.mockResolvedValue(true);
		toastClose.mockResolvedValue(undefined);
		storeAck.mockResolvedValue(undefined);
		settingsSet.mockReset().mockResolvedValue(null);
		windowDefaultsMerge.mockClear();
		subscriptions.length = 0;
		storeSubscribe.mockImplementation(async (onUpdate) => {
			const onmessage = (messages: unknown[], live: unknown[] = []) =>
				onUpdate.onmessage({ messages: messages.map(withModuleSwitches), live });
			subscriptions.push([{ onmessage }]);
			onmessage([{ kind: 'snapshot', epoch: 1, seq: 0, entries: [] }]);
		});
	});

	it('names the app for screen readers only, and has no header: the menu bar is all there is above the windows', () => {
		render(App);

		const heading = screen.getByRole('heading', { name: 'Streamline' });
		expect(heading).toHaveClass('sr-only');
		expect(screen.queryByRole('banner')).not.toBeInTheDocument();
		const menuBar = screen.getByRole('menubar');
		expect(menuBar.nextElementSibling).toBe(screen.getByRole('main'));
	});

	it('has the menus of the bar, in this order', async () => {
		render(App);

		expect(
			within(screen.getByRole('menubar'))
				.getAllByRole('menuitem')
				.map((entry) => entry.textContent?.trim())
		).toEqual(['Settings', 'View', 'Modules', 'Help']);
	});

	it('shows the version from Rust in the status bar', async () => {
		render(App);

		expect(await screen.findByText(/v1\.2\.3/)).toBeInTheDocument();
		expect(screen.getByText('0 encoders active')).toBeInTheDocument();
	});

	it('offers the Help menu, with the version from Rust', async () => {
		render(App);
		await screen.findByText(/v1\.2\.3/);

		await fireEvent.click(screen.getByRole('menuitem', { name: 'Help' }));

		expect(await screen.findByRole('menuitem', { name: 'Version 1.2.3' })).toBeInTheDocument();
	});

	it('leaves the version out when Rust does not answer', async () => {
		appVersion.mockRejectedValue(new Error('no IPC'));
		const unhandledRejection = vi.fn();
		process.on('unhandledRejection', unhandledRejection);

		const { container } = render(App);
		await new Promise((resolve) => setTimeout(resolve, 0));
		process.off('unhandledRejection', unhandledRejection);

		expect(unhandledRejection).not.toHaveBeenCalled();
		expect(container.textContent).not.toMatch(/\bv\b/);
	});

	it('cuts off what sticks out of the app, with nothing that can scroll to it', () => {
		const { container } = render(App);

		expect(container.firstElementChild).toHaveClass('overflow-clip');
	});

	it('shows the module windows of the active layout above the status bar', async () => {
		layoutActive.mockResolvedValue(deckLayout);

		render(App);

		const moduleWindow = await screen.findByRole('region', { name: 'Deck: A' });
		expect(screen.getByRole('main')).toContainElement(moduleWindow);
	});

	it('shows the encoders module in its window, with the status from the host store', async () => {
		encoderList.mockResolvedValue([
			{
				name: 'Main stream',
				encoderId: 'main',
				bitrateKbps: 128,
				sampleRate: 44100,
				channels: 2,
				host: 'radio.example',
				port: 8000,
				tls: false,
				mount: '/live',
				username: null,
				publicListing: false,
				streamName: null,
				description: null,
				genre: null,
				url: null
			}
		]);
		layoutActive.mockResolvedValue({
			id: 'main',
			name: 'Main',
			isActive: true,
			createdAt: 0,
			updatedAt: 0,
			instances: [
				{
					id: 'encoders-1',
					moduleId: 'streamline.encoders',
					title: '',
					x: 10,
					y: 10,
					width: 400,
					height: 300,
					zIndex: 1,
					minimized: false,
					settingsJson: '{}'
				}
			]
		});
		render(App);
		await vi.waitFor(() => expect(subscriptions).toHaveLength(1));

		subscriptions[0][0].onmessage([
			{
				kind: 'snapshot',
				epoch: 1,
				seq: 1,
				entries: [
					{
						instance: 'main',
						interface: 'streamline:encoder@1',
						state: {
							state: 'failed',
							lastError: 'auth',
							bytes: 0,
							secondsEncoded: 0,
							bitrateKbps: 128,
							listeners: null,
							dropoutsPcm: 0,
							dropoutsNet: 0,
							bufferedSeconds: 0
						}
					}
				]
			}
		]);

		const moduleWindow = await screen.findByRole('region', { name: 'Encoders' });
		expect(await within(moduleWindow).findByText('Main stream')).toBeInTheDocument();
		expect(
			await within(moduleWindow).findByText('The server refused the user name or password.')
		).toBeInTheDocument();
	});

	it('shows the web UI of a module that the app has no window for of its own', async () => {
		layoutActive.mockResolvedValue({
			...deckLayout,
			instances: [{ ...deckLayout.instances[0], moduleId: 'com.alice.jingles', title: '' }]
		});
		render(App);
		const moduleWindow = await screen.findByRole('region', { name: 'com.alice.jingles' });
		expect(within(moduleWindow).queryByTitle('com.alice.jingles')).not.toBeInTheDocument();

		subscriptions[0][0].onmessage([
			{
				kind: 'patch',
				epoch: 1,
				seq: 1,
				instance: 'deck-a',
				interface: 'streamline:module@1',
				changes: { status: 'running', available: true, run: 1, instanceId: 'deck-a' }
			}
		]);

		const frame = await within(moduleWindow).findByTitle<HTMLIFrameElement>('com.alice.jingles');
		expect(frame.src).toBe('streamline-module://localhost/com.alice.jingles/');
		expect(moduleWindow.querySelector('[data-resize-edge]')).toBeInTheDocument();
	});

	it('takes the windows of a module that is off or hidden away, and puts them back in their place', async () => {
		const [deck] = deckLayout.instances;
		layoutActive.mockResolvedValue({
			...deckLayout,
			instances: [
				{ ...deck, moduleId: 'com.alice.jingles', title: '' },
				{ ...deck, id: 'output-a', moduleId: 'streamline.local-output', title: '', x: 400 }
			]
		});
		render(App);
		const windowOf = (name: string) => screen.queryByRole('region', { name });
		const jingles = await screen.findByRole('region', { name: 'com.alice.jingles' });
		const place = jingles.getAttribute('style');
		const output = windowOf('Local Output');
		const outputPlace = output?.getAttribute('style');
		const switchTo = async (seq: number, enabled: boolean, hidden: boolean) => {
			const modules = { 'com.alice.jingles': { builtIn: false, enabled, hidden } };
			subscriptions[0][0].onmessage([
				{ kind: 'patch', epoch: 1, seq, ...switches({}), changes: { modules } }
			]);
			await tick();
		};

		await switchTo(1, false, false);
		expect(windowOf('com.alice.jingles')).not.toBeInTheDocument();
		await switchTo(2, true, false);
		expect(windowOf('com.alice.jingles')?.getAttribute('style')).toBe(place);
		await switchTo(3, true, true);
		expect(windowOf('com.alice.jingles')).not.toBeInTheDocument();
		await switchTo(4, true, false);
		expect(windowOf('com.alice.jingles')?.getAttribute('style')).toBe(place);

		expect(windowOf('Local Output')).toBe(output);
		expect(output?.getAttribute('style')).toBe(outputPlace);
	});

	describe('adding and closing windows', () => {
		const size = { width: 480, height: 208 };
		const installed = {
			'streamline.deck': {
				builtIn: true,
				enabled: true,
				hidden: false,
				windowSize: size,
				ports: [{ name: 'out', label: null, kind: 'output' as const }]
			},
			'com.alice.jingles': {
				builtIn: false,
				enabled: true,
				hidden: false,
				name: { en: 'Jingles' },
				windowSize: size,
				ports: []
			}
		};
		const window = (id: string, moduleId: string): ModuleInstance => ({
			...deckLayout.instances[0],
			id,
			moduleId,
			title: ''
		});
		const entry = (instance: string, name: string, state: object) => ({
			instance,
			interface: `streamline:${name}@1`,
			state
		});
		let seq: number;

		async function open(windows: ModuleInstance[], ...entries: object[]) {
			seq = 1;
			layoutActive.mockResolvedValue({ ...deckLayout, instances: windows });
			render(App);
			await vi.waitFor(() => expect(subscriptions).toHaveLength(1));
			subscriptions[0][0].onmessage([
				{ kind: 'snapshot', epoch: 1, seq, entries: [switches(installed), ...entries] }
			]);
			await tick();
		}

		async function askToClose(name: string) {
			const moduleWindow = await screen.findByRole('region', { name });
			await fireEvent.click(within(moduleWindow).getByRole('button', { name: 'Close window' }));
			return screen.findByRole('dialog', { name: 'Close this window?' });
		}

		beforeEach(() => {
			layoutRemoveInstance.mockClear();
			layoutAddInstance.mockReset();
			layoutAddInstance.mockImplementation(async (moduleId: string, place: object) => ({
				...window('new', moduleId),
				...place
			}));
		});

		it('adds a window of an installed module from the Modules menu, with the name of the module', async () => {
			await open([]);
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Modules' }));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Add new window' }));
			const menu = screen.getByRole('menu', { name: 'Add new window' });
			expect(
				within(menu)
					.getAllByRole('menuitem')
					.map((item) => item.textContent?.trim())
			).toEqual(['Deck', 'Jingles']);

			await fireEvent.click(within(menu).getByRole('menuitem', { name: 'Jingles' }));

			expect(await screen.findByRole('region', { name: 'Jingles' })).toBeInTheDocument();
			expect(layoutAddInstance).toHaveBeenCalledExactlyOnceWith(
				'com.alice.jingles',
				expect.objectContaining(size)
			);
		});

		it('has the name of a module that is not installed any more in the title of its window', async () => {
			const gone = { status: 'stopped', stopReason: 'notInstalled', name: { en: 'Clock' } };
			await open([window('a', 'com.bob.clock')], entry('a', 'module', gone));

			expect(await screen.findByRole('region', { name: 'Clock' })).toBeInTheDocument();
		});

		it('warns in red about a deck that plays, also with the question turned off', async () => {
			const settings = entry('host', 'settings', { 'ui.askBeforeClosingWindow': false });
			await open(
				[window('a', 'streamline.deck')],
				settings,
				entry('a', 'deck', { isPlaying: true })
			);

			const dialog = await askToClose('Deck');

			expect(within(dialog).getByRole('alert')).toHaveTextContent(
				'This deck is playing. If you close the window, it stops at once.'
			);
		});

		it('closes a deck that does not play without a question once that is turned off', async () => {
			const settings = entry('host', 'settings', { 'ui.askBeforeClosingWindow': false });
			await open(
				[window('a', 'streamline.deck')],
				settings,
				entry('a', 'deck', { isPlaying: false })
			);
			const moduleWindow = await screen.findByRole('region', { name: 'Deck' });

			await fireEvent.click(within(moduleWindow).getByRole('button', { name: 'Close window' }));

			await vi.waitFor(() => expect(layoutRemoveInstance).toHaveBeenCalledWith('a'));
			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
		});

		it('warns in red about the last Local Output window, and not about one of two', async () => {
			const output = 'streamline.local-output';
			await open([window('a', output), { ...window('b', output), title: 'Second' }]);

			const first = await askToClose('Local Output');
			expect(within(first).getByRole('alert').textContent).toBe('');
			await fireEvent.click(within(first).getByRole('button', { name: 'Close window' }));

			const last = await askToClose('Local Output: Second');
			expect(within(last).getByRole('alert')).toHaveTextContent(
				'the sound on this computer stops. The stream goes on.'
			);
		});

		it('warns about a Local Output window only while no other one plays on its device', async () => {
			const module = 'streamline.local-output';
			const plays = (instance: string, deviceName: string) =>
				entry(instance, 'local-output', {
					deviceId: `host:${deviceName}`,
					deviceName,
					status: 'open',
					volume: 1
				});
			await open(
				['a', 'b', 'c'].map((id) => ({ ...window(id, module), title: id.toUpperCase() })),
				plays('a', 'Speakers'),
				plays('b', 'Headphones'),
				plays('c', 'Headphones')
			);

			const alone = await askToClose('Local Output: A');
			expect(within(alone).getByRole('alert')).toHaveTextContent(
				'This is the only window that plays on Speakers. If you close it, the sound there stops.'
			);
			await fireEvent.click(within(alone).getByRole('button', { name: 'Cancel' }));

			const shares = await askToClose('Local Output: B');
			expect(within(shares).getByRole('alert').textContent).toBe('');
		});

		it('warns in red about a Microphone window while someone is live on it', async () => {
			const windows = ['a', 'b'].map((id) => ({
				...window(id, 'streamline.microphone'),
				title: id.toUpperCase()
			}));
			await open(
				windows,
				entry('a', 'microphone', { status: 'open', isLive: true }),
				entry('b', 'microphone', { status: 'open', isLive: false })
			);

			const live = await askToClose('Microphone: A');
			expect(within(live).getByRole('alert')).toHaveTextContent(
				'You are live on this microphone. If you close the window, it goes silent at once.'
			);
			await fireEvent.click(within(live).getByRole('button', { name: 'Cancel' }));

			const offAir = await askToClose('Microphone: B');
			expect(within(offAir).getByRole('alert').textContent).toBe('');
		});

		it.each([
			[true, 1],
			[false, 0]
		])(
			'says that the stream goes on without the last Encoders window, on air (%s)',
			async (active, times) => {
				await open([window('a', 'streamline.encoders')], entry('host', 'on-air', { active }));

				const dialog = await askToClose('Encoders');

				const texts = within(dialog).queryAllByText(
					'You are on air. The stream goes on without this window.'
				);
				expect(texts).toHaveLength(times);
				expect(within(dialog).queryByRole('alert')).not.toBeInTheDocument();
			}
		);
	});

	it('shows no window before the host has said which modules are off', async () => {
		layoutActive.mockResolvedValue(deckLayout);
		storeSubscribe.mockResolvedValue(undefined);
		render(App);

		await vi.waitFor(() => expect(layoutActive).toHaveBeenCalled());
		await new Promise((resolve) => setTimeout(resolve, 0));

		expect(screen.queryAllByRole('region', { name: /Deck/ })).toHaveLength(0);
	});

	it('shows the windows of the layout that the user picks in the View menu, and marks that one', async () => {
		const { id, name, isActive, createdAt, updatedAt } = deckLayout;
		const main = { id, name, isActive, createdAt, updatedAt };
		const evening = { ...main, id: 'evening', name: 'Evening', isActive: false };
		const [deck] = deckLayout.instances;
		layoutActive.mockResolvedValue(deckLayout);
		layoutList.mockResolvedValue([main, evening]);
		render(App);
		await screen.findByRole('region', { name: 'Deck: A' });
		const openLayouts = async () => {
			await fireEvent.click(screen.getByRole('menuitem', { name: 'View' }));
			await fireEvent.click(await screen.findByRole('menuitem', { name: 'Layout' }));
			return screen.findByRole('menu', { name: 'Layout' });
		};

		const submenu = await openLayouts();
		layoutActive.mockResolvedValue({
			...deckLayout,
			...evening,
			instances: [{ ...deck, id: 'deck-b', title: 'B' }]
		});
		layoutList.mockResolvedValue([
			{ ...main, isActive: false },
			{ ...evening, isActive: true }
		]);
		await fireEvent.click(within(submenu).getByRole('menuitemradio', { name: 'Evening' }));

		expect(await screen.findByRole('region', { name: 'Deck: B' })).toBeInTheDocument();
		expect(layoutSwitch).toHaveBeenCalledExactlyOnceWith('evening');
		expect(screen.queryByRole('region', { name: 'Deck: A' })).not.toBeInTheDocument();
		const marked = within(await openLayouts()).getByRole('menuitemradio', { checked: true });
		expect(marked).toHaveTextContent('Evening');
	});

	describe('while the state of a new window is on its way', () => {
		const [deck] = deckLayout.instances;
		const output = { ...deck, moduleId: 'streamline.local-output', title: '', x: 400 };
		const encoders = { ...deck, moduleId: 'streamline.encoders', title: '', x: 800 };
		const evening = {
			...deckLayout,
			id: 'evening',
			name: 'Evening',
			instances: [
				{ ...deck, id: 'deck-b', title: 'B' },
				{ ...output, id: 'output-b' },
				{ ...encoders, id: 'encoders-b' }
			]
		};
		const windowSize = { width: 480, height: 208 };
		const modulesThatAre = (enabled: boolean) => ({
			modules: {
				'streamline.deck': { builtIn: true, enabled, hidden: false, windowSize, ports: [] },
				'streamline.local-output': { builtIn: true, enabled, hidden: false }
			}
		});
		const DECK = 'streamline:deck@1';
		const OUTPUT = 'streamline:local-output@1';
		const emptyDeck = { currentSong: null, volume: 1, isPlaying: false, startFailed: false };
		const openOutput = { deviceId: 'pipewire:a', deviceName: 'A', status: 'open', volume: 1 };
		let seq: number;
		let answerTheList: (encoders: never[]) => void;

		const patch = (instance: string, storeInterface: string, changes: object) => ({
			kind: 'patch',
			epoch: 1,
			seq: ++seq,
			instance,
			interface: storeInterface,
			changes
		});

		async function hostSends(...messages: object[]) {
			subscriptions[0][0].onmessage(messages);
			await tick();
		}

		/** The app with an engine. No state of a deck or an output is there but those in `states`. */
		async function open(layout: object, states: object[] = []) {
			seq = 0;
			layoutActive.mockResolvedValue(layout);
			encoderList.mockReturnValue(new Promise((resolve) => (answerTheList = resolve)));
			render(App);
			await vi.waitFor(() => expect(subscriptions).toHaveLength(1));
			const clock = { instance: 'audio-clock', interface: 'streamline:audio-clock@1', state: {} };
			const modules = { ...switches({}), state: modulesThatAre(true) };
			const entries = [modules, clock, ...states];
			await hostSends({ kind: 'snapshot', epoch: 1, seq, entries });
		}

		function listLayouts() {
			const { id, name, isActive, createdAt, updatedAt } = deckLayout;
			const summary = { id, name, isActive, createdAt, updatedAt };
			const other = { ...summary, id: 'evening', name: 'Evening', isActive: false };
			layoutList.mockResolvedValue([summary, other]);
		}

		async function pickEvening() {
			await fireEvent.click(screen.getByRole('menuitem', { name: 'View' }));
			await fireEvent.click(await screen.findByRole('menuitem', { name: 'Layout' }));
			await fireEvent.click(await screen.findByRole('menuitemradio', { name: 'Evening' }));
		}

		const removed = (instance: string, storeInterface: string) => ({
			kind: 'removed',
			epoch: 1,
			seq: ++seq,
			instance,
			interface: storeInterface
		});

		const windowIds = () =>
			[...document.querySelectorAll<HTMLElement>('[data-window-id]')].map(
				(element) => element.dataset.windowId
			);

		/** Every text that a Deck and a Local Output show in the place of their messages from now on. */
		function recordTexts() {
			const texts = { deck: new Set<string>(), output: new Set<string>() };
			const all = (selector: string) =>
				[...document.querySelectorAll(selector)].map((element) => element.textContent!.trim());
			const observer = new MutationObserver(() => {
				const messageOfDeck = '[data-deck-window] > div:not(:has([data-testid="deck-title"]))';
				const textsOfDeck = all(`[data-testid="deck-title"], ${messageOfDeck}`);
				for (const text of textsOfDeck) texts.deck.add(text);
				const textsOfOutput = '[data-testid="local-output-status"], [data-local-output] option';
				for (const text of all(textsOfOutput)) texts.output.add(text);
			});
			observer.observe(document.body, { childList: true, characterData: true, subtree: true });
			onTestFinished(() => observer.disconnect());
			return texts;
		}

		it('says nothing of it in the windows of a layout, neither the old one nor the new one', async () => {
			listLayouts();
			let endTheSwitch!: (isSwitched: boolean) => void;
			layoutSwitch.mockReturnValueOnce(new Promise((resolve) => (endTheSwitch = resolve)));
			await open({ ...deckLayout, instances: [deck, { ...output, id: 'output-a' }] }, [
				{ instance: 'deck-a', interface: DECK, state: emptyDeck },
				{ instance: 'output-a', interface: OUTPUT, state: openOutput }
			]);
			const texts = recordTexts();
			await pickEvening();

			await hostSends(removed('deck-a', DECK), removed('output-a', OUTPUT));
			expect(screen.getByRole('region', { name: 'Deck: A' })).toBeInTheDocument();
			layoutActive.mockResolvedValue(evening);
			endTheSwitch(true);

			// They wait a second for it, and no longer.
			const encodersWindow = await screen.findByRole(
				'region',
				{ name: 'Encoders' },
				{ timeout: 3_000 }
			);
			expect(screen.getByRole('region', { name: 'Deck: B' })).toBeInTheDocument();
			expect(texts).toEqual({ deck: new Set(['Drop a song here']), output: new Set(['', 'A']) });
			expect(within(encodersWindow).queryByText('No encoders yet')).not.toBeInTheDocument();

			await hostSends(patch('deck-b', DECK, emptyDeck), patch('output-b', OUTPUT, openOutput));
			expect(texts).toEqual({ deck: new Set(['Drop a song here']), output: new Set(['', 'A']) });
			answerTheList([]);
			expect(await within(encodersWindow).findByText('No encoders yet')).toBeInTheDocument();
		});

		it('shows the song of a deck that goes along all the time, where it is', async () => {
			listLayouts();
			const currentSong = { id: null, title: 'The song', artist: null, album: null };
			const playing = { ...emptyDeck, currentSong, duration: 60, isReady: true, isPlaying: true };
			await open(deckLayout, [
				{ instance: 'deck-a', interface: DECK, state: { ...playing, position: 12.5 } }
			]);
			const texts = recordTexts();
			const positions = new Set<string>();
			const observer = new MutationObserver(() => {
				const shown = document.querySelector('[data-testid="deck-position"]');
				if (shown) positions.add(shown.textContent!.trim());
			});
			observer.observe(document.body, { childList: true, characterData: true, subtree: true });
			onTestFinished(() => observer.disconnect());
			layoutActive.mockResolvedValue({
				...evening,
				instances: [{ ...deck, id: 'deck-b' }]
			});

			await pickEvening();
			await hostSends(removed('deck-a', DECK));
			await hostSends(patch('deck-b', DECK, playing));
			await new Promise((resolve) => setTimeout(resolve, 20));
			expect(windowIds()).toEqual(['deck-a']);
			const position = { instance: 'deck-b', interface: DECK, field: 'position', value: 12.5 };
			subscriptions[0][0].onmessage([], [position]);

			await vi.waitFor(() => expect(windowIds()).toEqual(['deck-b']));
			expect(texts.deck).toEqual(new Set(['The song']));
			expect(positions).toEqual(new Set(['0:12.5']));
		});

		describe('of another layout', () => {
			const noDevice = { deviceId: null, deviceName: null, status: 'none', volume: 1 };
			const opening = { ...noDevice, status: 'opening' };
			const whole = {
				open: 'Local Output: A | A |',
				none: 'Local Output: no device | No output device | No output device. The stream keeps going.',
				opening: 'Local Output | No output device | Opening the device. The stream keeps going.'
			};

			/** All that the Local Outputs show from now on, with their titles. */
			function recordOutputs() {
				const shown = new Set<string>();
				const observer = new MutationObserver(() => {
					for (const moduleWindow of document.querySelectorAll('[data-window-id^="output-"]')) {
						const parts = ['[data-title-text]', 'option', '[data-testid="local-output-status"]'];
						const texts = parts.map(
							(part) => moduleWindow.querySelector(part)?.textContent?.trim() ?? ''
						);
						shown.add(texts.join(' | ').trim());
						expect(moduleWindow).toHaveAccessibleName(texts[0]);
					}
				});
				observer.observe(document.body, {
					attributes: true,
					childList: true,
					characterData: true,
					subtree: true
				});
				onTestFinished(() => observer.disconnect());
				return shown;
			}

			async function openOutputAndPickEvening(state: object) {
				listLayouts();
				await open({ ...deckLayout, instances: [{ ...output, id: 'output-a' }] }, [
					{ instance: 'output-a', interface: OUTPUT, state }
				]);
				await vi.waitFor(() => expect(windowIds()).toEqual(['output-a']));
				layoutActive.mockResolvedValue({
					...evening,
					instances: [{ ...output, id: 'output-b' }]
				});
				const shown = recordOutputs();
				await pickEvening();
				await hostSends(removed('output-a', OUTPUT));
				return shown;
			}

			const oldWindowStays = async () => {
				await new Promise((resolve) => setTimeout(resolve, 20));
				expect(windowIds()).toEqual(['output-a']);
			};

			it('shows a Local Output whole all the time, and the new one once its device is open', async () => {
				const shown = await openOutputAndPickEvening(openOutput);
				await oldWindowStays();
				await hostSends(patch('output-b', OUTPUT, opening));
				await oldWindowStays();

				await hostSends(patch('output-b', OUTPUT, openOutput));

				await vi.waitFor(() => expect(windowIds()).toEqual(['output-b']));
				expect(shown).toEqual(new Set([whole.open]));
			});

			it('shows one without a device whole all the time too', async () => {
				const shown = await openOutputAndPickEvening(noDevice);
				await oldWindowStays();

				await hostSends(patch('output-b', OUTPUT, noDevice));

				await vi.waitFor(() => expect(windowIds()).toEqual(['output-b']));
				expect(shown).toEqual(new Set([whole.none]));
			});

			it('says that a device opens when that takes more than a second', async () => {
				const shown = await openOutputAndPickEvening(openOutput);
				await hostSends(patch('output-b', OUTPUT, opening));

				await vi.waitFor(() => expect(windowIds()).toEqual(['output-b']), { timeout: 3_000 });

				expect(shown).toEqual(new Set([whole.open, whole.opening]));
			});

			it('keeps the name of a plugin that is gone in its title', async () => {
				const MODULE = 'streamline:module@1';
				const plugin = { ...deck, id: 'plugin-a', moduleId: 'com.alice.jingles', title: '' };
				const gone = { status: 'stopped', stopReason: 'notInstalled', name: { en: 'Jingles' } };
				listLayouts();
				let endTheSwitch!: (isSwitched: boolean) => void;
				layoutSwitch.mockReturnValueOnce(new Promise((resolve) => (endTheSwitch = resolve)));
				await open({ ...deckLayout, instances: [plugin] }, [
					{ instance: 'plugin-a', interface: MODULE, state: gone }
				]);
				const moduleWindow = await screen.findByRole('region', { name: 'Jingles' });
				await pickEvening();

				await hostSends(removed('plugin-a', MODULE));

				expect(moduleWindow).toHaveAccessibleName('Jingles');
				expect(moduleWindow.querySelector('[data-title-pending]')).toBeNull();
				expect(within(moduleWindow).getByText("This module isn't installed.")).toBeInTheDocument();
				layoutActive.mockResolvedValue({ ...evening, instances: [] });
				endTheSwitch(true);
				await vi.waitFor(() => expect(windowIds()).toEqual([]));
			});
		});

		it('says nothing of it in a Deck that the user adds', async () => {
			await open({ ...deckLayout, instances: [] });
			const texts = recordTexts();
			layoutAddInstance.mockResolvedValueOnce(evening.instances[0]);

			await fireEvent.click(screen.getByRole('menuitem', { name: 'Modules' }));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Add new window' }));
			const menu = screen.getByRole('menu', { name: 'Add new window' });
			await fireEvent.click(within(menu).getByRole('menuitem', { name: 'Deck' }));

			await screen.findByRole('region', { name: 'Deck: B' });
			expect(texts.deck).toEqual(new Set(['Drop a song here']));
			await hostSends(patch('deck-b', DECK, emptyDeck));
			expect(texts.deck).toEqual(new Set(['Drop a song here']));
		});

		it('says nothing of it when the modules come back on', async () => {
			await open(evening);
			await hostSends(patch('host', 'streamline:modules@1', modulesThatAre(false)));
			expect(screen.queryByRole('region', { name: 'Deck: B' })).not.toBeInTheDocument();
			const texts = recordTexts();

			await hostSends(patch('host', 'streamline:modules@1', modulesThatAre(true)));

			expect(screen.getByRole('region', { name: 'Deck: B' })).toBeInTheDocument();
			expect(texts).toEqual({ deck: new Set(['Drop a song here']), output: new Set(['']) });
		});
	});

	describe('the title of a Local Output', () => {
		const OUTPUT = 'streamline:local-output@1';
		const PENDING = '[data-title-pending]';
		const output = (id: string, title = '') => ({
			...deckLayout.instances[0],
			id,
			moduleId: 'streamline.local-output',
			title
		});
		const headphones = {
			deviceId: 'pipewire:headphones',
			deviceName: 'Headphones',
			status: 'open',
			volume: 1
		};
		const noDevice = { deviceId: null, deviceName: null, status: 'none', volume: 1 };
		const clock = { instance: 'audio-clock', interface: 'streamline:audio-clock@1', state: {} };
		const modules = switches({
			'streamline.local-output': {
				builtIn: true,
				enabled: true,
				hidden: false,
				name: null,
				windowSize: null,
				ports: []
			}
		});
		let seq: number;

		async function hostSends(instance: string, changes: object) {
			seq += 1;
			subscriptions[0][0].onmessage([
				{ kind: 'patch', epoch: 1, seq, instance, interface: OUTPUT, changes }
			]);
			await tick();
		}

		async function open(windows: object[], outputs: Record<string, object>, engine = [clock]) {
			seq = 1;
			layoutActive.mockResolvedValue({ ...deckLayout, instances: windows });
			render(App);
			await vi.waitFor(() => expect(subscriptions).toHaveLength(1));
			const states = Object.entries(outputs).map(([instance, state]) => ({
				instance,
				interface: OUTPUT,
				state
			}));
			const entries = [modules, ...engine, ...states];
			subscriptions[0][0].onmessage([{ kind: 'snapshot', epoch: 1, seq, entries }]);
			return vi.waitFor(() => {
				const shown = [...document.querySelectorAll<HTMLElement>('[data-window-id]')];
				expect(shown).toHaveLength(windows.length);
				return shown;
			});
		}

		it('has the device, unless the user gave the window a name', async () => {
			const [unnamed, named] = await open([output('a'), output('b', 'Booth')], {
				a: headphones,
				b: { ...headphones, deviceName: 'Speakers' }
			});

			expect(unnamed).toHaveAccessibleName('Local Output: Headphones');
			expect(within(unnamed).getByText('Local Output: Headphones')).toBeInTheDocument();
			expect(named).toHaveAccessibleName('Local Output: Booth');
			await hostSends('b', { status: 'missing' });
			expect(named).toHaveAccessibleName('Local Output: Booth');
		});

		it('follows the device: another one, a missing one and none', async () => {
			const [moduleWindow] = await open([output('a')], { a: headphones });

			await hostSends('a', { deviceId: 'pipewire:usb', deviceName: 'USB Audio (2)' });
			expect(moduleWindow).toHaveAccessibleName('Local Output: USB Audio (2)');
			await hostSends('a', { status: 'missing' });
			expect(moduleWindow).toHaveAccessibleName('Local Output: USB Audio (2) (missing)');
			await hostSends('a', { status: 'opening' });
			expect(moduleWindow).toHaveAccessibleName('Local Output: USB Audio (2)');
			await hostSends('a', noDevice);
			expect(moduleWindow).toHaveAccessibleName('Local Output: no device');
			expect(moduleWindow.querySelector(PENDING)).toBeNull();
		});

		it('stays away until the device is known, so that nobody sees half a title', async () => {
			const [moduleWindow] = await open([output('a'), output('b', 'Booth')], {});
			const pending = () => [...document.querySelectorAll(PENDING)].map((it) => it.textContent);
			expect(pending()).toEqual(['Local Output']);

			await hostSends('a', { ...noDevice, status: 'opening' });
			expect(pending()).toEqual(['Local Output']);
			expect(moduleWindow).toHaveAccessibleName('Local Output');
			await hostSends('a', headphones);

			expect(pending()).toEqual([]);
			expect(moduleWindow).toHaveAccessibleName('Local Output: Headphones');
		});

		it('is there at once when the app has no audio engine', async () => {
			const [moduleWindow] = await open([output('a')], {}, []);

			expect(moduleWindow).toHaveAccessibleName('Local Output');
			expect(moduleWindow.querySelector(PENDING)).toBeNull();
		});

		it('says nothing when the user empties the name before the device is known', async () => {
			const [moduleWindow] = await open([output('a', 'Booth')], {
				a: { ...noDevice, status: 'opening' }
			});
			await fireEvent.dblClick(within(moduleWindow).getByText('Local Output: Booth'));
			const field = within(moduleWindow).getByRole('textbox', { name: 'Window name' });

			await fireEvent.input(field, { target: { value: '' } });
			await fireEvent.keyDown(field, { key: 'Enter' });

			expect(moduleWindow.querySelector(PENDING)).toHaveTextContent('Local Output');
			expect(moduleWindow).toHaveAccessibleName('Local Output');
		});

		it('comes back when the user empties the name, which the field says already', async () => {
			const [moduleWindow] = await open([output('a', 'Booth')], { a: headphones });
			await fireEvent.dblClick(within(moduleWindow).getByText('Local Output: Booth'));
			const field = within(moduleWindow).getByRole('textbox', { name: 'Window name' });
			expect(field).toHaveValue('Booth');
			expect(field).toHaveAttribute('placeholder', 'Local Output: Headphones');

			await fireEvent.input(field, { target: { value: '' } });
			await fireEvent.keyDown(field, { key: 'Enter' });

			expect(moduleWindow).toHaveAccessibleName('Local Output: Headphones');
		});

		it('is what the question before closing the window says too', async () => {
			const [moduleWindow] = await open([output('a'), output('b')], {
				a: headphones,
				b: { ...headphones, status: 'missing' }
			});

			await fireEvent.click(within(moduleWindow).getByRole('button', { name: 'Close window' }));

			const dialog = await screen.findByRole('dialog');
			expect(within(dialog).getByText('Local Output: Headphones')).toBeInTheDocument();
			expect(within(dialog).getByRole('alert')).toHaveTextContent(
				'This is the only window that plays on Headphones.'
			);
		});
	});

	describe('windows of one module', () => {
		const window = (id: string, moduleId: string, title: string) => ({
			...deckLayout.instances[0],
			id,
			moduleId,
			title,
			width: 400,
			height: 300
		});

		it('show the same encoders and start errors in every Encoders window', async () => {
			encoderList.mockResolvedValue([
				{
					name: 'Main stream',
					encoderId: 'main',
					bitrateKbps: 128,
					sampleRate: 44100,
					channels: 2,
					host: 'radio.example',
					port: 8000,
					tls: false,
					mount: '/live',
					username: null,
					publicListing: false,
					streamName: null,
					description: null,
					genre: null,
					url: null
				}
			]);
			encoderStart.mockRejectedValue({ kind: 'noEngine' });
			layoutActive.mockResolvedValue({
				...deckLayout,
				instances: [
					window('encoders-a', 'streamline.encoders', 'A'),
					{ ...window('encoders-b', 'streamline.encoders', 'B'), x: 450 }
				]
			});
			render(App);
			const first = await screen.findByRole('region', { name: 'Encoders: A' });
			const second = await screen.findByRole('region', { name: 'Encoders: B' });
			expect(await within(first).findByText('Main stream')).toBeInTheDocument();

			await fireEvent.click(within(first).getByTitle('Start'));

			const text = 'Streamline runs without audio, so no encoder can start.';
			expect(await within(first).findByText(text)).toBeInTheDocument();
			expect(await within(second).findByText(text)).toBeInTheDocument();
			expect(within(second).getByText('Main stream')).toBeInTheDocument();
		});

		it('have the delay of their own output behind the gear of a Local Output window', async () => {
			layoutActive.mockResolvedValue({
				...deckLayout,
				instances: [
					window('output-a', 'streamline.local-output', 'A'),
					{ ...window('output-b', 'streamline.local-output', 'B'), x: 450 }
				]
			});
			render(App);
			const second = await screen.findByRole('region', { name: 'Local Output: B' });
			await vi.waitFor(() => expect(subscriptions).toHaveLength(1));
			const entries = ['output-a', 'output-b'].map((instance, index) => ({
				instance,
				interface: 'streamline:local-output@1',
				state: { deviceId: null, deviceName: null, status: 'none', volume: 1, delayMs: index * 20 }
			}));
			subscriptions[0][0].onmessage([{ kind: 'snapshot', epoch: 1, seq: 1, entries }]);

			await fireEvent.click(within(second).getByRole('button', { name: 'Settings' }));
			const dialog = await screen.findByRole('dialog', { name: 'Settings' });
			const slider = within(dialog).getByRole<HTMLInputElement>('slider', { name: 'Delay' });
			expect(slider).toHaveValue('20');
			await fireEvent.input(slider, { target: { value: '30' } });
			await vi.waitFor(() => expect(outputTryDelay).toHaveBeenCalledWith('output-b', 30));

			await fireEvent.keyDown(dialog, { key: 'Escape' });
			const question = screen.getByRole('dialog', { name: 'Not everything is saved' });
			await fireEvent.click(within(question).getByRole('button', { name: 'Close anyway' }));
			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			await vi.waitFor(() => expect(outputTryDelay).toHaveBeenLastCalledWith('output-b', null));
		});

		it('have the channels and the Local Outputs of a microphone behind the gear of its window', async () => {
			layoutActive.mockResolvedValue({
				...deckLayout,
				instances: [
					window('mic-a', 'streamline.microphone', ''),
					{ ...window('output-a', 'streamline.local-output', 'Booth'), x: 450 }
				]
			});
			render(App);
			await vi.waitFor(() => expect(subscriptions).toHaveLength(1));
			const entries = [
				{ instance: 'audio-clock', interface: 'streamline:audio-clock@1', state: {} },
				{
					instance: 'mic-a',
					interface: 'streamline:microphone@1',
					state: { status: 'open', inputDevice: { id: 'a', name: 'Desk' }, channelCount: 2 }
				},
				{
					instance: 'output-a',
					interface: 'streamline:local-output@1',
					state: { deviceId: null, deviceName: null, status: 'none', volume: 1, delayMs: 0 }
				}
			];
			subscriptions[0][0].onmessage([{ kind: 'snapshot', epoch: 1, seq: 1, entries }]);
			const microphone = await screen.findByRole('region', { name: 'Microphone: Desk' });

			await fireEvent.click(within(microphone).getByRole('button', { name: 'Settings' }));
			const dialog = await screen.findByRole('dialog', { name: 'Settings' });
			const output = within(dialog).getByLabelText<HTMLSelectElement>('Hear yourself in');
			expect([...output.options].map(({ text }) => text.trim())).toEqual([
				'The first Local Output',
				'Local Output: Booth'
			]);
			await fireEvent.change(within(dialog).getByLabelText('Channels'), {
				target: { value: '0,1' }
			});
			await fireEvent.click(within(dialog).getByRole('button', { name: 'Save' }));

			await vi.waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument());
			expect(layoutUpdateInstance).toHaveBeenLastCalledWith('mic-a', {
				settingsJson: JSON.stringify({ channels: [0, 1] })
			});
		});

		it('show an output of their own in every Local Output window', async () => {
			layoutActive.mockResolvedValue({
				...deckLayout,
				instances: [
					window('output-a', 'streamline.local-output', 'A'),
					{ ...window('output-b', 'streamline.local-output', 'B'), x: 450 }
				]
			});
			render(App);
			const first = await screen.findByRole('region', { name: 'Local Output: A' });
			const second = await screen.findByRole('region', { name: 'Local Output: B' });
			await vi.waitFor(() => expect(subscriptions).toHaveLength(1));

			subscriptions[0][0].onmessage([
				{
					kind: 'snapshot',
					epoch: 1,
					seq: 1,
					entries: [
						...['Speakers', 'Headphones'].map((deviceName, index) => ({
							instance: ['output-a', 'output-b'][index],
							interface: 'streamline:local-output@1',
							state: {
								deviceId: `pipewire:${deviceName.toLowerCase()}`,
								deviceName,
								status: 'open',
								volume: 1
							}
						})),
						{
							instance: 'audio-devices',
							interface: 'streamline:audio-devices@1',
							state: {
								outputs: [
									{ id: 'pipewire:speakers', name: 'Speakers', isDefault: true },
									{ id: 'pipewire:headphones', name: 'Headphones', isDefault: false }
								],
								inputs: []
							}
						}
					]
				}
			]);

			for (const [moduleWindow, deviceId] of [
				[first, 'pipewire:speakers'],
				[second, 'pipewire:headphones']
			] as const) {
				await vi.waitFor(() =>
					expect(within(moduleWindow).getByRole('combobox')).toHaveValue(deviceId)
				);
			}
		});
	});

	it('shows the deck in a deck window', async () => {
		layoutActive.mockResolvedValue(deckLayout);

		render(App);

		const moduleWindow = await screen.findByRole('region', { name: 'Deck: A' });
		// The host published no deck, as it does without an audio engine.
		expect(within(moduleWindow).getByText(/No audio engine/)).toBeInTheDocument();
	});

	it('shows what a deck says in its own window only, and not with the toasts of the app', async () => {
		layoutActive.mockResolvedValue({
			...deckLayout,
			instances: [deckLayout.instances[0], { ...deckLayout.instances[0], id: 'deck-b', title: 'B' }]
		});
		render(App);
		const windowB = await screen.findByRole('region', { name: 'Deck: B' });
		await vi.waitFor(() => expect(subscriptions).toHaveLength(1));

		subscriptions[0][0].onmessage([
			{ kind: 'snapshot', epoch: 1, seq: 1, entries: [] },
			{
				kind: 'event',
				epoch: 1,
				seq: 2,
				instance: 'deck-b',
				interface: 'streamline:deck@1',
				event: 'loadFailed',
				payload: { reason: 'missing', file: 'jingle.mp3' }
			}
		]);

		expect(await within(windowB).findByRole('alert')).toHaveTextContent(
			"Couldn't load jingle.mp3: the file is missing."
		);
		expect(screen.getAllByRole('alert')).toHaveLength(1);
	});

	it('shows the library in a library window', async () => {
		libraryPage.mockResolvedValue({ items: [], total: 0 });
		layoutActive.mockResolvedValue({
			...deckLayout,
			instances: [{ ...deckLayout.instances[0], moduleId: 'streamline.library', title: '' }]
		});

		render(App);

		const moduleWindow = await screen.findByRole('region', { name: 'Library' });
		expect(await within(moduleWindow).findByText('No songs yet')).toBeInTheDocument();
	});

	it('gives the library windows "Ask before removing from a folder" in the settings dialog, one setting for all of them', async () => {
		libraryPage.mockResolvedValue({ items: [], total: 0 });
		layoutActive.mockResolvedValue({
			...deckLayout,
			instances: [
				{ ...deckLayout.instances[0], moduleId: 'streamline.library', title: '' },
				{ ...deckLayout.instances[0], id: 'deck-b', title: 'B' }
			]
		});
		render(App);
		await vi.waitFor(() => expect(subscriptions).toHaveLength(1));
		subscriptions[0][0].onmessage([
			{
				kind: 'snapshot',
				epoch: 1,
				seq: 1,
				entries: [
					{
						instance: 'host',
						interface: 'streamline:settings@1',
						state: { 'library.askBeforeRemovingFromFolder': false }
					}
				]
			}
		]);
		const libraryWindow = await screen.findByRole('region', { name: 'Library' });
		const deckWindow = screen.getByRole('region', { name: 'Deck: B' });

		expect(within(deckWindow).queryByRole('button', { name: 'Settings' })).not.toBeInTheDocument();
		await fireEvent.click(within(libraryWindow).getByRole('button', { name: 'Settings' }));
		const setting = await screen.findByRole('switch', {
			name: 'Ask before removing from a folder'
		});
		await vi.waitFor(() => expect(setting).not.toBeChecked());
		expect(screen.queryByRole('button', { name: /Apply/ })).not.toBeInTheDocument();
		await fireEvent.click(setting);

		expect(settingsSet).toHaveBeenLastCalledWith('library.askBeforeRemovingFromFolder', true);
	});

	it('gives the library windows "Check all media when Streamline starts", off by default, and puts it back when it is not saved', async () => {
		libraryPage.mockResolvedValue({ items: [], total: 0 });
		settingsSet.mockRejectedValue({ kind: 'db', message: 'the disk is full' });
		layoutActive.mockResolvedValue({
			...deckLayout,
			instances: [{ ...deckLayout.instances[0], moduleId: 'streamline.library', title: '' }]
		});
		render(App);
		const libraryWindow = await screen.findByRole('region', { name: 'Library' });

		await fireEvent.click(within(libraryWindow).getByRole('button', { name: 'Settings' }));
		const setting = await screen.findByRole('switch', {
			name: 'Check all media when Streamline starts'
		});
		expect(setting).not.toBeChecked();
		await fireEvent.click(setting);

		expect(settingsSet).toHaveBeenLastCalledWith('library.checkAllMediaAtStart', true);
		await vi.waitFor(() => expect(setting).not.toBeChecked());
		expect(await screen.findByText("Couldn't save the setting. Try again.")).toBeInTheDocument();
	});

	describe('"Compact view" of the library windows', () => {
		const songs = {
			items: [
				{
					entryId: 1,
					songId: 'song-1',
					title: 'Help!',
					artist: 'The Beatles',
					album: 'Help!',
					durationSec: 141,
					path: '/music/1.mp3',
					missing: false
				}
			],
			total: 1
		};
		const libraryLayout = {
			...deckLayout,
			instances: [
				{ ...deckLayout.instances[0], moduleId: 'streamline.library', title: '' },
				{
					...deckLayout.instances[0],
					id: 'library-b',
					moduleId: 'streamline.library',
					title: '2',
					x: 400
				}
			]
		};
		const rowOf = (windowName: string) =>
			within(screen.getByRole('region', { name: windowName }))
				.getByRole('button', { name: /Help!/ })
				.closest('li')!;
		const openSettings = async (windowName: string) => {
			await fireEvent.click(
				within(screen.getByRole('region', { name: windowName })).getByRole('button', {
					name: 'Settings'
				})
			);
			return screen.findByRole('switch', { name: 'Compact view' });
		};

		beforeEach(() => {
			libraryPage.mockResolvedValue(songs);
			layoutActive.mockResolvedValue(libraryLayout);
		});

		afterEach(() => {
			windowDefaults.mockResolvedValue({});
		});

		it('is off in a window that has no value of its own and no default: rows of 44 px', async () => {
			render(App);
			await screen.findByRole('region', { name: 'Library' });

			const setting = await openSettings('Library');

			expect(setting).not.toBeChecked();
			await vi.waitFor(() => expect(rowOf('Library')).toHaveStyle({ height: '44px' }));
		});

		it('makes the rows of that window 24 px, and saves the value with the window, and not for the other window', async () => {
			render(App);
			await screen.findByRole('region', { name: 'Library: 2' });
			const setting = await openSettings('Library');

			await fireEvent.click(setting);

			await vi.waitFor(() => expect(setting).toBeChecked());
			expect(layoutUpdateInstance).toHaveBeenLastCalledWith('deck-a', {
				settingsJson: JSON.stringify({ compactView: true })
			});
			await vi.waitFor(() => expect(rowOf('Library')).toHaveStyle({ height: '24px' }));
			expect(rowOf('Library: 2')).toHaveStyle({ height: '44px' });
		});

		it('follows the default of the library windows, and a window with a value of its own keeps it', async () => {
			windowDefaults.mockResolvedValue({
				'streamline.library': JSON.stringify({ compactView: true })
			});
			layoutActive.mockResolvedValue({
				...libraryLayout,
				instances: [
					libraryLayout.instances[0],
					{
						...libraryLayout.instances[1],
						settingsJson: JSON.stringify({ compactView: false })
					}
				]
			});
			render(App);
			await screen.findByRole('region', { name: 'Library: 2' });

			await vi.waitFor(() => expect(rowOf('Library')).toHaveStyle({ height: '24px' }));
			expect(rowOf('Library: 2')).toHaveStyle({ height: '44px' });
			expect(await openSettings('Library')).toBeChecked();
		});
	});

	describe('the settings of plugins', () => {
		const NOTES = 'com.alice.notes';
		const LOGGER = 'com.alice.logger';
		const number = {
			key: 'number',
			label: { en: 'A number', nl: 'Een getal' },
			inForm: true,
			kind: 'number' as const,
			default: 10,
			minimum: 0,
			maximum: 60,
			step: 0.5,
			unit: { en: 'seconds', nl: 'seconden' }
		};
		const form = (overrides: Partial<SettingsForm> = {}, shared = false): SettingsForm => ({
			name: { en: 'Notes', nl: 'Notities' },
			isHeadless: false,
			settings: [{ ...number, shared }],
			pageHeight: null,
			...overrides
		});
		const notes = (id: string, title: string) => ({
			...deckLayout.instances[0],
			id,
			moduleId: NOTES,
			title
		});
		const show = (settings: Record<string, SettingsForm>) => ({
			instance: 'host',
			interface: 'streamline:modules@1',
			state: { modules: {}, settings }
		});

		async function openWith(settings: Record<string, SettingsForm>) {
			layoutActive.mockResolvedValue({
				...deckLayout,
				instances: [notes('notes-a', 'A'), notes('notes-b', 'B')]
			});
			render(App);
			await vi.waitFor(() => expect(subscriptions).toHaveLength(1));
			subscriptions[0][0].onmessage([
				{ kind: 'snapshot', epoch: 1, seq: 0, entries: [show(settings)] }
			]);
			await screen.findByRole('region', { name: `${NOTES}: A` });
		}

		const openSettings = async (title: string) => {
			const region = screen.getByRole('region', { name: `${NOTES}: ${title}` });
			await fireEvent.click(within(region).getByRole('button', { name: 'Settings' }));
			return screen.findByRole('dialog', { name: 'Settings' });
		};
		const field = () => screen.getByRole<HTMLInputElement>('textbox', { name: 'A number' });
		async function enter(value: string) {
			await fireEvent.input(field(), { target: { value } });
			await fireEvent.change(field());
		}
		const applyButtons = () => screen.queryAllByRole('button', { name: /default|all windows/ });
		const settingsMenu = async () => {
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Settings' }));
			const entry = screen.getByRole('menuitem', { name: 'Modules without a window' });
			await fireEvent.click(entry);
		};

		afterEach(() => overwriteGetLocale(() => 'en'));

		it('show in the dialog of a window, in the language of the app, and are saved in that window', async () => {
			overwriteGetLocale(() => 'nl');
			await openWith({ [NOTES]: form() });
			const region = screen.getByRole('region', { name: `${NOTES}: A` });
			await fireEvent.click(within(region).getByRole('button', { name: 'Instellingen' }));

			const dialog = await screen.findByRole('dialog', { name: 'Instellingen' });

			expect(dialog).toHaveTextContent('seconden');
			const input = within(dialog).getByRole('textbox', { name: 'Een getal' });
			await fireEvent.input(input, { target: { value: '25' } });
			await fireEvent.change(input);
			expect(layoutUpdateInstance).toHaveBeenCalledWith('notes-a', {
				settingsJson: '{"number":25}'
			});
		});

		it('of a singleton are the same in each window, without the buttons for a window of its own', async () => {
			await openWith({ [NOTES]: form({}, true) });
			await openSettings('A');
			expect(applyButtons()).toEqual([]);

			await enter('25');

			expect(windowDefaultsMerge).toHaveBeenCalledExactlyOnceWith(NOTES, '{"number":25}');
			await fireEvent.keyDown(window, { key: 'Escape' });
			await openSettings('B');
			expect(field()).toHaveValue('25');
		});

		it('of one without a window open from the Settings menu, in front of the whole app', async () => {
			const logger = form({ name: { en: 'Logger' }, isHeadless: true }, true);
			await openWith({ [NOTES]: form(), [LOGGER]: logger });
			await settingsMenu();
			expect(screen.queryByRole('menuitem', { name: 'Notes' })).not.toBeInTheDocument();

			await fireEvent.click(screen.getByRole('menuitem', { name: 'Logger' }));

			const dialog = await screen.findByRole('dialog', { name: 'Settings' });
			expect(dialog).toHaveTextContent('Logger');
			expect(dialog.closest('[data-modal]')).not.toBeNull();
			expect(applyButtons()).toEqual([]);
			await enter('25');
			expect(windowDefaultsMerge).toHaveBeenCalledExactlyOnceWith(LOGGER, '{"number":25}');
			await vi.waitFor(() => expect(field()).toHaveValue('25'));

			await fireEvent.keyDown(window, { key: 'Escape' });
			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
		});

		it('go when it is turned off, and stay closed when it is back', async () => {
			const logger = form({ name: { en: 'Logger' }, isHeadless: true }, true);
			await openWith({ [LOGGER]: logger });
			await settingsMenu();
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Logger' }));
			await screen.findByRole('dialog', { name: 'Settings' });
			const change = async (seq: number, settings: Record<string, SettingsForm>) => {
				const about = { epoch: 1, instance: 'host', interface: 'streamline:modules@1' };
				subscriptions[0][0].onmessage([{ kind: 'patch', seq, ...about, changes: { settings } }]);
				await tick();
			};

			await change(1, {});
			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			await change(2, { [LOGGER]: logger });

			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
		});

		it('have the page of the plugin in the dialog, for the window that it was opened from', async () => {
			await openWith({ [NOTES]: form({ pageHeight: 120 }) });
			subscriptions[0][0].onmessage([
				{
					kind: 'patch',
					epoch: 1,
					seq: 1,
					instance: 'notes-b',
					interface: 'streamline:module@1',
					changes: { moduleId: NOTES, status: 'running', run: 1, instanceId: 'notes-b' }
				}
			]);

			const dialog = await openSettings('B');

			const page = await within(dialog).findByTitle<HTMLIFrameElement>(`${NOTES}: Settings`);
			expect(page.src).toBe(`streamline-module://localhost/${NOTES}/settings`);
			expect(within(dialog).getByRole('group')).toHaveStyle({ height: '120px' });
		});

		it.each([
			['a window', false],
			['one without a window', true]
		])(
			'are saved as the page of %s has them, also when the dialog closes before that',
			async (_which, isHeadless) => {
				const answers: (() => void)[] = [];
				const slowly = () => new Promise<null>((resolve) => answers.push(() => resolve(null)));
				const moduleId = isHeadless ? LOGGER : NOTES;
				const instanceId = isHeadless ? LOGGER : 'notes-a';
				await openWith({ [moduleId]: form({ pageHeight: 120, isHeadless }, isHeadless) });
				subscriptions[0][0].onmessage([
					{
						kind: 'patch',
						epoch: 1,
						seq: 1,
						instance: instanceId,
						interface: 'streamline:module@1',
						changes: { moduleId, status: 'running', run: 1, instanceId }
					}
				]);
				if (isHeadless) {
					await settingsMenu();
					await fireEvent.click(screen.getByRole('menuitem', { name: 'Notes' }));
				} else await openSettings('A');
				const page = await screen.findByTitle<HTMLIFrameElement>(`${moduleId}: Settings`);
				// The places of the windows are saved by now.
				const command = isHeadless ? windowDefaultsMerge : layoutUpdateInstance;
				for (let time = 0; time < 3; time++) command.mockImplementationOnce(slowly);
				const { port1, port2 } = new MessageChannel();
				const data = { moduleId, event: 'opened' };
				const source = page.contentWindow;
				window.dispatchEvent(new MessageEvent('message', { source, data, ports: [port2] }));
				for (const value of [11, 12, 13]) {
					port1.postMessage(
						JSON.stringify({ id: value, kind: 'saveSetting', key: 'number', value })
					);
				}
				// The page sends it after what it saves, so by then all of that is here.
				port1.postMessage(JSON.stringify({ id: 1, kind: 'escape' }));
				await vi.waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument());
				expect(answers).toHaveLength(1);
				for (let answered = 0; answered < 3; answered++) {
					await vi.waitFor(() => expect(answers.length).toBeGreaterThan(answered));
					answers[answered]();
				}

				const last = '{"number":13}';
				if (isHeadless) expect(windowDefaultsMerge).toHaveBeenLastCalledWith(LOGGER, last);
				else
					expect(layoutUpdateInstance).toHaveBeenLastCalledWith('notes-a', { settingsJson: last });
				port1.close();
			}
		);
	});

	describe('the logo in the background', () => {
		const logo = () =>
			screen.getByRole('main').querySelector('img[data-testid="background-logo"]')!;

		it('lies in the area of the module windows, behind every one of them', async () => {
			layoutActive.mockResolvedValue(deckLayout);

			render(App);
			const moduleWindow = await screen.findByRole('region', { name: 'Deck: A' });

			expect(logo()).toBeInTheDocument();
			expect(
				Boolean(logo().compareDocumentPosition(moduleWindow) & Node.DOCUMENT_POSITION_FOLLOWING)
			).toBe(true);
			expect(logo()).toHaveClass('absolute', '-z-10');
		});

		it('is centred in that area, and half as wide as its smaller side', () => {
			render(App);

			expect(screen.getByRole('main').className).toContain('[container-type:size]');
			expect(logo()).toHaveClass(
				'top-1/2',
				'left-1/2',
				'-translate-x-1/2',
				'-translate-y-1/2',
				'size-[50cqmin]'
			);
		});

		it('is faint, and one light tint, so that its dark blue parts show on the dark theme', () => {
			render(App);

			expect(logo()).toHaveClass('opacity-10', 'brightness-0', 'invert');
		});

		it('takes no click, drag or drop, and screen readers skip it', () => {
			render(App);

			expect(logo()).toHaveClass('pointer-events-none');
			expect(logo()).toHaveAttribute('aria-hidden', 'true');
			expect(logo()).toHaveAttribute('alt', '');
			expect(logo()).toHaveAttribute('draggable', 'false');
			expect(screen.queryByRole('img')).not.toBeInTheDocument();
		});

		it('is the logo of the project, without the metadata of the editor that made it', () => {
			expect(logoSource).toContain('<svg');
			expect(logoSource).toContain('viewBox="0 0 1024 1024"');
			expect(logoSource).not.toMatch(/inkscape|sodipodi|<!--|<metadata/i);
		});
	});

	it('makes the selected song quieter and leaves the keys alone when the user goes to another window, and brings both back', async () => {
		libraryPage.mockResolvedValue({
			items: [
				{
					entryId: 1,
					songId: 'help',
					title: 'Help!',
					artist: null,
					album: null,
					durationSec: 139,
					path: '/music/help.mp3',
					missing: false
				}
			],
			total: 1
		});
		layoutActive.mockResolvedValue({
			...deckLayout,
			instances: [
				deckLayout.instances[0],
				{ ...deckLayout.instances[0], id: 'library-a', moduleId: 'streamline.library', title: '' }
			]
		});
		render(App);
		const song = await screen.findByRole('button', { name: /Help!/ });
		await fireEvent.pointerDown(song);
		await fireEvent.click(song);
		const inFocus = song.className;

		await fireEvent.pointerDown(screen.getByRole('region', { name: 'Deck: A' }));
		expect(song).toHaveAttribute('aria-pressed', 'true');
		expect(song.className).not.toBe(inFocus);

		await fireEvent.keyDown(document.body, { key: 'Escape' });
		expect(song).toHaveAttribute('aria-pressed', 'true');

		await fireEvent.pointerDown(screen.getByText('Library'));
		expect(song.className).toBe(inFocus);
		await fireEvent.keyDown(document.body, { key: 'Escape' });
		expect(song).toHaveAttribute('aria-pressed', 'false');
	});

	it('seeks with the arrow keys in the deck whose window was clicked last, and not in another window', async () => {
		deckSeek.mockReset().mockResolvedValue(null);
		libraryPage.mockResolvedValue({ items: [], total: 0 });
		layoutActive.mockResolvedValue({
			...deckLayout,
			instances: [
				deckLayout.instances[0],
				{ ...deckLayout.instances[0], id: 'deck-b', title: 'B' },
				{ ...deckLayout.instances[0], id: 'library-a', moduleId: 'streamline.library', title: '' }
			]
		});
		render(App);
		await screen.findByRole('region', { name: 'Library' });
		await vi.waitFor(() => expect(subscriptions).toHaveLength(1));
		subscriptions[0][0].onmessage([
			{
				kind: 'snapshot',
				epoch: 1,
				seq: 1,
				entries: ['deck-a', 'deck-b'].map((instance) => ({
					instance,
					interface: 'streamline:deck@1',
					state: {
						currentSong: { title: 'Help!', artist: null },
						duration: 139,
						position: 20,
						isReady: true,
						loadId: 1
					}
				}))
			}
		]);
		const titleBar = (name: string) => within(screen.getByRole('region', { name })).getByText(name);

		for (const [deck, deckId] of [
			['Deck: A', 'deck-a'],
			['Deck: B', 'deck-b']
		]) {
			deckSeek.mockClear();
			await fireEvent.pointerDown(titleBar(deck));
			await fireEvent.keyDown(document.body, { key: 'ArrowRight' });
			expect(deckSeek, deck).toHaveBeenCalledExactlyOnceWith(deckId, 25);
		}

		deckSeek.mockClear();
		await fireEvent.pointerDown(titleBar('Library'));
		await fireEvent.keyDown(document.body, { key: 'ArrowRight' });
		expect(deckSeek).not.toHaveBeenCalled();
	});

	it('fills the window with the theme background', () => {
		const { container } = render(App);

		expect(container.firstElementChild).toHaveClass('h-screen', 'w-screen', 'bg-primary-950');
	});

	const hostSends = async (messages: unknown[]) => {
		await vi.waitFor(() => expect(subscriptions).toHaveLength(1));
		subscriptions[0][0].onmessage(messages);
	};

	it('shows what a module without a window says, apart from the toasts', async () => {
		render(App);

		await hostSends([
			{
				kind: 'snapshot',
				epoch: 1,
				seq: 1,
				entries: [
					{
						instance: 'com.alice.jingles',
						interface: 'streamline:module-messages@1',
						state: {
							moduleId: 'com.alice.jingles',
							name: { en: 'Jingles' },
							open: [{ id: 1, kind: 'info', text: 'Ready.', countdownMs: 8000, repeats: 0 }]
						}
					}
				]
			}
		]);

		const messages = await screen.findByRole('group', { name: 'Message from Jingles' });
		expect(within(messages).getByRole('alert')).toHaveTextContent('Ready.');
		expect(screen.getAllByText('Ready.')).toHaveLength(1);
	});

	describe('the toasts', () => {
		const loadFailed = {
			id: 5,
			kind: 'error',
			messageKey: 'deck_load_failed_missing',
			params: { file: 'jingle.mp3' },
			countdownMs: null,
			actionKey: null
		};

		const hostSends = async (messages: unknown[]) => {
			await vi.waitFor(() => expect(subscriptions).toHaveLength(1));
			subscriptions[0][0].onmessage(messages);
		};

		const toastsSnapshot = (seq: number, open: unknown[]) => ({
			kind: 'snapshot',
			epoch: 1,
			seq,
			entries: [{ instance: 'host', interface: 'streamline:toasts@1', state: { open } }]
		});

		it('shows no toast while the host has none open', async () => {
			render(App);

			await hostSends([toastsSnapshot(1, [])]);

			expect(screen.queryByRole('alert')).not.toBeInTheDocument();
		});

		it('shows the toast the host raised, and tells the host when it is dismissed', async () => {
			render(App);

			await hostSends([toastsSnapshot(1, [loadFailed])]);

			expect(await screen.findByRole('alert')).toHaveTextContent(
				"Couldn't load jingle.mp3: the file is missing."
			);
			await fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
			expect(toastClose).toHaveBeenCalledExactlyOnceWith(5, false);
		});

		it('shows the toast above an open dialog', async () => {
			render(App);

			await hostSends([
				{
					kind: 'snapshot',
					epoch: 1,
					seq: 1,
					entries: [
						{
							instance: 'host',
							interface: 'streamline:dialogs@1',
							state: {
								open: [
									{
										id: 0,
										titleKey: 'quit_on_air_title',
										messageKey: 'quit_on_air_message',
										buttons: [{ choice: 'quit', labelKey: 'quit_on_air_quit' }],
										cancelChoice: 'quit'
									}
								]
							}
						},
						{ instance: 'host', interface: 'streamline:toasts@1', state: { open: [loadFailed] } }
					]
				}
			]);

			const dialogLayer = (await screen.findByRole('dialog')).closest('[data-modal]')!;
			const toastLayer = (await screen.findByRole('alert')).closest('.fixed')!;
			const zIndex = (layer: Element) => Number(/\bz-\[?(\d+)/.exec(layer.className)?.[1] ?? 0);
			const comesLater = Boolean(
				dialogLayer.compareDocumentPosition(toastLayer) & Node.DOCUMENT_POSITION_FOLLOWING
			);
			expect(
				zIndex(toastLayer) > zIndex(dialogLayer) ||
					(zIndex(toastLayer) === zIndex(dialogLayer) && comesLater)
			).toBe(true);
		});

		it('takes the toast off the screen when the host closes it', async () => {
			render(App);
			await hostSends([toastsSnapshot(1, [loadFailed])]);
			await screen.findByRole('alert');

			subscriptions[0][0].onmessage([
				{
					kind: 'patch',
					epoch: 1,
					seq: 2,
					instance: 'host',
					interface: 'streamline:toasts@1',
					changes: { open: [] }
				}
			]);

			await vi.waitFor(() => expect(screen.queryByRole('alert')).not.toBeInTheDocument());
		});
	});

	it('marks the stored audio clock among the open devices, and the stored buffer', async () => {
		render(App);
		await vi.waitFor(() => expect(subscriptions).toHaveLength(1));
		subscriptions[0][0].onmessage([
			{
				kind: 'snapshot',
				epoch: 1,
				seq: 1,
				entries: [
					{
						instance: 'host',
						interface: 'streamline:settings@1',
						state: { 'audio.clock': 'host:speakers', 'audio.bufferFrames': 128 }
					},
					{
						instance: 'audio-clock',
						interface: 'streamline:audio-clock@1',
						state: {
							devices: [
								{
									id: 'host:speakers',
									name: 'Speakers',
									isInput: false,
									isThere: true,
									isPluggedIn: true,
									bufferFrames: 128
								}
							]
						}
					}
				]
			}
		]);

		await fireEvent.click(screen.getByRole('menuitem', { name: 'Settings' }));
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Audio clock' }));

		expect(screen.getByRole('menuitemradio', { name: 'Speakers' })).toBeChecked();
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Audio buffer' }));
		expect(screen.getByRole('menuitemradio', { name: '128 frames (2.7 ms)' })).toBeChecked();
	});

	describe('the audio host', () => {
		const settingsSnapshot = (host: string) => ({
			kind: 'snapshot',
			epoch: 1,
			seq: 1,
			entries: [
				{ instance: 'host', interface: 'streamline:settings@1', state: { 'audio.host': host } }
			]
		});
		const openAudioMenu = async () => {
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Settings' }));
			await vi.waitFor(() =>
				expect(screen.getByRole('menuitem', { name: 'Audio host' })).toBeEnabled()
			);
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Audio host' }));
		};

		it('marks the stored audio host and stores the one the user picks', async () => {
			render(App);
			await vi.waitFor(() => expect(subscriptions).toHaveLength(1));
			subscriptions[0][0].onmessage([settingsSnapshot('pipewire')]);

			await openAudioMenu();
			await vi.waitFor(() =>
				expect(screen.getByRole('menuitemradio', { name: 'PipeWire' })).toBeChecked()
			);
			await fireEvent.click(screen.getByRole('menuitemradio', { name: 'PulseAudio' }));

			expect(settingsSet).toHaveBeenCalledExactlyOnceWith('audio.host', 'pulseaudio');
		});

		it('marks Auto until the store says otherwise', async () => {
			render(App);

			await openAudioMenu();

			expect(screen.getByRole('menuitemradio', { name: 'Auto' })).toBeChecked();
		});
	});

	describe('the DMABUF renderer item in the Graphics submenu', () => {
		const settingsSnapshot = (state: Record<string, unknown>) => ({
			kind: 'snapshot',
			epoch: 1,
			seq: 1,
			entries: [{ instance: 'host', interface: 'streamline:settings@1', state }]
		});
		const openGraphicsMenu = async () => {
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Settings' }));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Graphics' }));
		};
		const dmabufItem = () =>
			screen.getByRole('menuitemcheckbox', { name: 'Share graphics memory with the GPU (DMABUF)' });

		beforeEach(() => {
			vi.spyOn(navigator, 'userAgent', 'get').mockReturnValue(
				'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko)'
			);
		});

		afterEach(() => {
			vi.restoreAllMocks();
		});

		it('is off until the host says otherwise', async () => {
			render(App);

			await openGraphicsMenu();

			expect(dmabufItem()).not.toBeChecked();
		});

		it('shows the setting the host has, and turns it off again', async () => {
			render(App);
			await vi.waitFor(() => expect(subscriptions).toHaveLength(1));
			subscriptions[0][0].onmessage([settingsSnapshot({ 'ui.dmabufRenderer': true })]);
			await openGraphicsMenu();
			await vi.waitFor(() => expect(dmabufItem()).toBeChecked());

			await fireEvent.click(dmabufItem());

			expect(settingsSet).toHaveBeenLastCalledWith('ui.dmabufRenderer', false);
		});
	});

	describe('the snap windows item', () => {
		const hostSends = async (messages: unknown[]) => {
			await vi.waitFor(() => expect(subscriptions).toHaveLength(1));
			subscriptions[0][0].onmessage(messages);
		};

		const settingsSnapshot = (snapWindows: boolean) => ({
			kind: 'snapshot',
			epoch: 1,
			seq: 1,
			entries: [
				{
					instance: 'host',
					interface: 'streamline:settings@1',
					state: { 'ui.snapWindows': snapWindows }
				}
			]
		});
		const openViewMenu = () => fireEvent.click(screen.getByRole('menuitem', { name: 'View' }));
		const snapItem = () => screen.getByRole('menuitemcheckbox', { name: 'Snap windows' });

		it('is on until the host says otherwise', async () => {
			render(App);

			await openViewMenu();

			expect(snapItem()).toBeChecked();
		});

		it('shows the setting the host has', async () => {
			render(App);

			await hostSends([settingsSnapshot(false)]);

			await openViewMenu();
			await vi.waitFor(() => expect(snapItem()).not.toBeChecked());
		});

		it('switches the setting off and on in the host', async () => {
			render(App);
			await hostSends([settingsSnapshot(true)]);
			await openViewMenu();

			await fireEvent.click(snapItem());
			expect(settingsSet).toHaveBeenLastCalledWith('ui.snapWindows', false);

			subscriptions[0][0].onmessage([
				{
					kind: 'patch',
					epoch: 1,
					seq: 2,
					instance: 'host',
					interface: 'streamline:settings@1',
					changes: { 'ui.snapWindows': false }
				}
			]);
			await openViewMenu();
			await vi.waitFor(() => expect(snapItem()).not.toBeChecked());

			await fireEvent.click(snapItem());
			expect(settingsSet).toHaveBeenLastCalledWith('ui.snapWindows', true);
		});
	});

	describe('the bring windows into view item', () => {
		const viewport = { width: 500, height: 280 };

		const openViewMenu = () => fireEvent.click(screen.getByRole('menuitem', { name: 'View' }));

		beforeEach(() => {
			vi.spyOn(Element.prototype, 'clientWidth', 'get').mockImplementation(() => viewport.width);
			vi.spyOn(Element.prototype, 'clientHeight', 'get').mockImplementation(() => viewport.height);
			vi.stubGlobal(
				'ResizeObserver',
				class {
					observe() {}
					unobserve() {}
					disconnect() {}
				}
			);
		});

		afterEach(() => {
			vi.restoreAllMocks();
			vi.unstubAllGlobals();
		});

		it('moves the window that sticks out of the app back inside, and saves its new place', async () => {
			layoutActive.mockResolvedValue({
				...deckLayout,
				instances: [{ ...deckLayout.instances[0], x: 900, y: 50 }]
			});
			render(App);
			const deckWindow = await screen.findByRole('region', { name: 'Deck: A' });
			expect(deckWindow).toHaveStyle({ left: '900px' });
			await openViewMenu();

			await fireEvent.click(screen.getByRole('menuitem', { name: 'Bring windows into view' }));

			await vi.waitFor(() => expect(deckWindow).toHaveStyle({ left: '200px', top: '50px' }));
			expect(layoutUpdateInstance).toHaveBeenCalledWith('deck-a', {
				x: 200,
				y: 50,
				width: 300,
				height: 200
			});
		});
	});

	describe('the on-air indicator', () => {
		const onAirSnapshot = (seq: number, active: boolean) => ({
			kind: 'snapshot',
			epoch: 1,
			seq,
			entries: [{ instance: 'host', interface: 'streamline:on-air@1', state: { active } }]
		});

		it('says off air before the host has said anything', () => {
			render(App);

			expect(screen.getByText('OFF AIR')).toBeInTheDocument();
		});

		it('says off air while the host says nothing is on air', async () => {
			render(App);

			await hostSends([onAirSnapshot(1, false)]);

			expect(screen.getByText('OFF AIR')).toBeInTheDocument();
		});

		it('says on air while the host says the app is on air', async () => {
			render(App);

			await hostSends([onAirSnapshot(1, true)]);

			await screen.findByText('ON AIR');
		});

		it('follows the host on and off air', async () => {
			render(App);
			await hostSends([onAirSnapshot(1, false)]);
			const patch = (seq: number, active: boolean) => ({
				kind: 'patch',
				epoch: 1,
				seq,
				instance: 'host',
				interface: 'streamline:on-air@1',
				changes: { active }
			});

			subscriptions[0][0].onmessage([patch(2, true)]);
			await screen.findByText('ON AIR');

			subscriptions[0][0].onmessage([patch(3, false)]);
			await screen.findByText('OFF AIR');
		});
	});

	describe('a dialog of a window', () => {
		const quitDialog = {
			id: 0,
			titleKey: 'quit_on_air_title',
			messageKey: 'quit_on_air_message',
			buttons: [
				{ choice: 'quit', labelKey: 'quit_on_air_quit' },
				{ choice: 'cancel', labelKey: 'quit_on_air_cancel' }
			],
			cancelChoice: 'cancel'
		};
		let seq: number;

		const hostSaysOpen = (open: unknown[]) =>
			subscriptions[0][0].onmessage([
				{
					kind: 'patch',
					epoch: 1,
					seq: ++seq,
					instance: 'host',
					interface: 'streamline:dialogs@1',
					changes: { open }
				}
			]);

		beforeEach(async () => {
			seq = 1;
			deckSeek.mockReset().mockResolvedValue(null);
			encoderList.mockResolvedValue([
				{
					name: 'Main stream',
					encoderId: 'main',
					bitrateKbps: 128,
					sampleRate: 44100,
					channels: 2,
					host: 'radio.example',
					port: 8000,
					tls: false,
					mount: '/live',
					username: null,
					publicListing: false,
					streamName: null,
					description: null,
					genre: null,
					url: null
				}
			]);
			layoutActive.mockResolvedValue({
				...deckLayout,
				instances: [
					deckLayout.instances[0],
					{
						...deckLayout.instances[0],
						id: 'encoders',
						moduleId: 'streamline.encoders',
						title: ''
					}
				]
			});
			render(App);
			await vi.waitFor(() => expect(subscriptions).toHaveLength(1));
			subscriptions[0][0].onmessage([
				{
					kind: 'snapshot',
					epoch: 1,
					seq,
					entries: [
						{ instance: 'host', interface: 'streamline:dialogs@1', state: { open: [] } },
						{
							instance: 'deck-a',
							interface: 'streamline:deck@1',
							state: {
								currentSong: { title: 'Help!', artist: null },
								duration: 139,
								position: 20,
								isReady: true,
								loadId: 1
							}
						}
					]
				}
			]);
			await screen.findByText('Main stream');
		});

		async function askToDelete() {
			const deleteButton = screen.getByRole('button', { name: 'Delete' });
			deleteButton.focus();
			await fireEvent.click(deleteButton);
			return screen.findByRole('dialog', { name: /Main stream/ });
		}

		it('starts on the button its module chose, and gives the focus back to what opened it', async () => {
			const question = await askToDelete();

			expect(within(question).getByRole('button', { name: 'Cancel' })).toHaveFocus();

			await fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			expect(screen.getByRole('button', { name: 'Delete' })).toHaveFocus();
		});

		it('leaves the menu bar and the keys of another window to the user', async () => {
			await askToDelete();
			expect(screen.getByRole('menubar')).toHaveProperty('inert', false);
			const deck = screen.getByRole('region', { name: 'Deck: A' });

			await fireEvent.pointerDown(within(deck).getByText('Deck: A'));
			await fireEvent.keyDown(document.body, { key: 'ArrowRight' });
			await fireEvent.keyDown(document.body, { key: 'Escape' });

			expect(deckSeek).toHaveBeenCalledExactlyOnceWith('deck-a', 25);
			expect(screen.getByRole('dialog', { name: /Main stream/ })).toBeInTheDocument();
		});

		describe('a save that the host refuses', () => {
			let refuse: () => void;

			const press = async (button: HTMLElement) => {
				await fireEvent.pointerDown(button);
				button.focus();
				await fireEvent.click(button);
			};

			beforeEach(async () => {
				encoderSave.mockReset().mockReturnValue(
					new Promise((_resolve, reject) => {
						refuse = () =>
							reject({
								kind: 'invalid',
								fields: [{ field: 'mount', error: { kind: 'invalidMount' } }]
							});
					})
				);
				await press(screen.getByRole('button', { name: 'Edit' }));
				await press(await screen.findByRole('button', { name: 'Save' }));
				// Chromium takes the focus from Save once it is disabled, so nothing has it.
				(document.activeElement as HTMLElement).blur();
			});

			const waitForError = () =>
				vi.waitFor(() => expect(screen.getByRole('textbox', { name: /Mount/ })).toBeInvalid());

			it('puts the focus on the field that is wrong', async () => {
				refuse();
				await waitForError();

				await vi.waitFor(() =>
					expect(screen.getByRole('textbox', { name: /Mount/ })).toHaveFocus()
				);
			});

			it('leaves the focus alone when the user has pressed a plain part of another window', async () => {
				await fireEvent.pointerDown(screen.getByText('Deck: A'));
				expect(document.body).toHaveFocus();

				refuse();
				await waitForError();
				await tick();

				expect(document.body).toHaveFocus();
			});
		});

		it('is behind the question of the app, which blocks everything, and gets the focus back after it', async () => {
			const question = await askToDelete();
			await fireEvent.pointerDown(question);

			hostSaysOpen([quitDialog]);
			const quit = await screen.findByRole('dialog', { name: 'On air' });
			expect(quit.closest('[data-modal]')).toHaveClass('fixed', 'inset-0', 'z-50');
			expect(question.closest('main')).toHaveClass('isolate');
			expect(screen.getByRole('menubar')).toHaveProperty('inert', true);
			await fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
			expect(dialogAnswer).toHaveBeenCalledExactlyOnceWith(0, 'cancel');

			hostSaysOpen([]);
			await vi.waitFor(() =>
				expect(screen.queryByRole('dialog', { name: 'On air' })).not.toBeInTheDocument()
			);
			expect(within(question).getByRole('button', { name: 'Cancel' })).toHaveFocus();
		});
	});

	describe('the quit dialog', () => {
		const quitDialog = {
			id: 0,
			titleKey: 'quit_on_air_title',
			messageKey: 'quit_on_air_message',
			buttons: [
				{ choice: 'quit', labelKey: 'quit_on_air_quit' },
				{ choice: 'cancel', labelKey: 'quit_on_air_cancel' }
			],
			cancelChoice: 'cancel'
		};

		const dialogsSnapshot = (seq: number, open: unknown[]) => ({
			kind: 'snapshot',
			epoch: 1,
			seq,
			entries: [{ instance: 'host', interface: 'streamline:dialogs@1', state: { open } }]
		});

		it('asks nothing while the host has no dialog open', async () => {
			render(App);

			await hostSends([dialogsSnapshot(1, [])]);

			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
		});

		it('shows the dialog the host opened, and answers it with the button that was clicked', async () => {
			render(App);

			await hostSends([dialogsSnapshot(1, [quitDialog])]);

			expect(await screen.findByRole('dialog', { name: 'On air' })).toHaveTextContent(
				'You are on air. Quit anyway?'
			);
			await fireEvent.click(screen.getByRole('button', { name: 'Quit' }));
			expect(dialogAnswer).toHaveBeenCalledExactlyOnceWith(0, 'quit');
		});

		it('closes the dialog when the host takes it off the list', async () => {
			render(App);
			await hostSends([dialogsSnapshot(1, [quitDialog])]);
			await screen.findByRole('dialog');

			subscriptions[0][0].onmessage([
				{
					kind: 'patch',
					epoch: 1,
					seq: 2,
					instance: 'host',
					interface: 'streamline:dialogs@1',
					changes: { open: [] }
				}
			]);

			await vi.waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument());
		});

		it('still shows the app when the host store cannot be reached', async () => {
			const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
			storeSubscribe.mockRejectedValue(new Error('no IPC'));

			render(App);

			expect(screen.getByRole('heading', { name: 'Streamline' })).toBeInTheDocument();
			await vi.waitFor(() => expect(warn).toHaveBeenCalled());
		});
	});

	describe('the window that installs a plugin', () => {
		const install = (step: object) => ({
			instance: 'host',
			interface: 'streamline:plugin-install@1',
			state: {
				open: {
					id: 5,
					file: 'jingles.slplugin',
					plugin: {
						moduleId: 'com.alice.jingles',
						name: { en: 'Jingles' },
						version: '1.0.0',
						author: 'Alice',
						homepage: null,
						windowSize: { width: 400, height: 300 }
					},
					update: null,
					step
				}
			}
		});
		const quitQuestion = {
			instance: 'host',
			interface: 'streamline:dialogs@1',
			state: {
				open: [
					{
						id: 3,
						titleKey: 'quit_on_air_title',
						messageKey: 'quit_on_air_message',
						buttons: [
							{ choice: 'quit', labelKey: 'quit_on_air_quit' },
							{ choice: 'cancel', labelKey: 'quit_on_air_cancel' }
						],
						cancelChoice: 'cancel',
						isWarning: false
					}
				]
			}
		};
		const theStoreHas = async (...entries: object[]) => {
			const [{ onmessage }] = subscriptions[0];
			onmessage([{ kind: 'snapshot', epoch: 1, seq: 0, entries }]);
			await tick();
		};
		const installWindow = () => screen.queryByRole('dialog', { name: 'Install a plugin' });
		const question = () => screen.queryByRole('dialog', { name: 'On air' });

		beforeEach(() => {
			layoutActive.mockResolvedValue({ ...deckLayout, instances: [] });
			pluginInstallClose.mockClear();
			dialogAnswer.mockClear();
		});

		it('makes way for the window of that plugin', async () => {
			layoutAddInstance.mockImplementation(async (moduleId: string, place: object) => ({
				...deckLayout.instances[0],
				id: 'new',
				moduleId,
				title: '',
				...place
			}));
			render(App);
			await theStoreHas(install({ kind: 'asking' }));
			expect(installWindow()).toBeInTheDocument();
			await theStoreHas(install({ kind: 'installed', isStarting: false, stopReason: null }));

			await fireEvent.click(await screen.findByRole('button', { name: 'Open its window' }));

			expect(await screen.findByRole('region', { name: 'com.alice.jingles' })).toBeInTheDocument();
			await vi.waitFor(() => expect(pluginInstallClose).toHaveBeenCalledExactlyOnceWith(5));
		});

		it.each([
			[{ enabled: false, hidden: false }, 'The plugin is still turned off.'],
			[{ enabled: true, hidden: true }, 'which is still hidden.'],
			[{ enabled: true, hidden: false }, 'The button below opens it.']
		])('says after an update what the switches of the plugin are: %o', async (switches, text) => {
			const jingles = { builtIn: false, name: { en: 'Jingles' }, ...switches };
			const installed = install({ kind: 'installed', isStarting: false, stopReason: null });
			const update = { installedVersion: '0.9.0', change: 'newer', affected: [] };
			const open = { ...installed.state.open, update };
			render(App);

			await theStoreHas(
				{
					instance: 'host',
					interface: 'streamline:modules@1',
					state: { modules: { 'com.alice.jingles': jingles }, settings: {} }
				},
				{ ...installed, state: { open } }
			);

			const dialog = screen.getByRole('dialog', { name: 'Update a plugin' });
			expect(dialog).toHaveTextContent(text);
		});

		it('waits for a question of the app, which keeps the focus and the keys', async () => {
			render(App);
			await theStoreHas(quitQuestion);
			const cancel = within(question()!).getByRole('button', { name: 'Cancel' });
			expect(cancel).toHaveFocus();

			await theStoreHas(quitQuestion, install({ kind: 'asking' }));

			expect(installWindow()).not.toBeInTheDocument();
			expect(cancel).toHaveFocus();
			await fireEvent.keyDown(cancel, { key: 'Escape' });
			expect(dialogAnswer).toHaveBeenCalledExactlyOnceWith(3, 'cancel');
			expect(pluginInstallClose).not.toHaveBeenCalled();

			await theStoreHas(install({ kind: 'asking' }));
			expect(within(installWindow()!).getByRole('button', { name: 'Cancel' })).toHaveFocus();
		});

		it.each([
			['that window', install({ kind: 'asking' })],
			['a question of the app', quitQuestion]
		])(
			'takes a dropped song to where the user dropped it, before %s covers it',
			async (_, over) => {
				layoutActive.mockResolvedValue(deckLayout);
				const { container } = render(App);
				await theStoreHas();
				await vi.waitFor(() =>
					expect(container.querySelector('[data-deck-window]')).not.toBeNull()
				);
				document.elementsFromPoint = () => [
					document.querySelector('[data-modal]') ??
						container.querySelector('[data-deck-window] div')!
				];
				const [{ onmessage }] = subscriptions[0];

				onmessage([
					{
						kind: 'event',
						epoch: 1,
						seq: 1,
						instance: 'host',
						interface: 'streamline:file-drop@1',
						event: 'dropped',
						payload: { paths: ['/music/a.mp3'], x: 40, y: 30, shift: false }
					},
					{
						kind: 'patch',
						epoch: 1,
						seq: 2,
						instance: over.instance,
						interface: over.interface,
						changes: over.state
					}
				]);

				await screen.findByRole('dialog');
				expect(deckLoadFile).toHaveBeenCalledExactlyOnceWith('deck-a', '/music/a.mp3', false);
				deckLoadFile.mockClear();
			}
		);

		it('goes away for a question of the app, and is back after it with the focus on Cancel', async () => {
			render(App);
			await theStoreHas(install({ kind: 'asking' }));
			within(installWindow()!).getByRole('button', { name: 'Install' }).focus();

			await theStoreHas(quitQuestion, install({ kind: 'asking' }));

			expect(installWindow()).not.toBeInTheDocument();
			expect(within(question()!).getByRole('button', { name: 'Cancel' })).toHaveFocus();
			await fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
			expect(dialogAnswer).toHaveBeenCalledExactlyOnceWith(3, 'cancel');
			expect(pluginInstallClose).not.toHaveBeenCalled();

			await theStoreHas(install({ kind: 'asking' }));
			expect(question()).not.toBeInTheDocument();
			expect(within(installWindow()!).getByRole('button', { name: 'Cancel' })).toHaveFocus();
		});

		describe('and the question about removing one', () => {
			const jingles = { builtIn: false, enabled: true, hidden: false, name: { en: 'Jingles' } };
			const deck = { builtIn: true, enabled: true, hidden: false, name: null };
			const installed = (modules: object) => ({
				instance: 'host',
				interface: 'streamline:modules@1',
				state: { modules, settings: {} }
			});
			const crashed = {
				instance: 'jingles-1',
				interface: 'streamline:module@1',
				state: { moduleId: 'com.alice.jingles', status: 'stopped', stopReason: 'crashed' }
			};
			const entries = [
				installed({ 'com.alice.jingles': jingles, 'streamline.deck': deck }),
				crashed
			];
			const removeWindow = () => screen.queryByRole('dialog', { name: 'Remove a plugin' });
			let forgetSettings: MockInstance<WindowModel['forgetSettings']>;

			beforeEach(() => {
				pluginRemove.mockClear();
				forgetSettings = vi.spyOn(WindowModel.prototype, 'forgetSettings');
				const settingsJson = '{"volume":3}';
				const window = { ...deckLayout.instances[0], id: 'jingles-1', settingsJson };
				layoutActive.mockResolvedValue({
					...deckLayout,
					instances: [{ ...window, moduleId: 'com.alice.jingles' }]
				});
			});

			it('removes the plugin of a window that does not run', async () => {
				render(App);
				await theStoreHas(...entries);
				await fireEvent.click(await screen.findByRole('button', { name: 'Remove plugin…' }));
				expect(removeWindow()).toHaveTextContent('It is in use.');

				await fireEvent.click(within(removeWindow()!).getByRole('button', { name: 'Remove' }));

				expect(pluginRemove).toHaveBeenCalledExactlyOnceWith('com.alice.jingles', true);
				await vi.waitFor(() => expect(removeWindow()).not.toBeInTheDocument());
			});

			it('says that a plugin without a window works once it does, also when it starts late', async () => {
				layoutActive.mockResolvedValue({ ...deckLayout, instances: [] });
				const running = {
					instance: 'com.alice.jingles',
					interface: 'streamline:module@1',
					state: { moduleId: 'com.alice.jingles', status: 'running', available: true }
				};
				render(App);
				await theStoreHas(entries[0]);
				await fireEvent.click(screen.getByRole('menuitem', { name: 'Settings' }));
				await fireEvent.click(await screen.findByRole('menuitem', { name: 'Remove plugin' }));
				await fireEvent.click(await screen.findByRole('menuitem', { name: 'Jingles' }));
				expect(removeWindow()).not.toHaveTextContent('works in the background');

				const [{ onmessage }] = subscriptions[0];
				const { state: changes, ...entry } = running;
				onmessage([{ kind: 'patch', epoch: 1, seq: 1, ...entry, changes }]);
				await tick();

				expect(removeWindow()).toHaveTextContent('It works in the background now');
			});

			it('stays until the plugin is gone for good, and says so when that fails', async () => {
				let fail = () => {};
				pluginRemove.mockReturnValueOnce(new Promise((_, reject) => (fail = () => reject('full'))));
				vi.spyOn(console, 'warn').mockImplementation(() => {});
				render(App);
				await theStoreHas(...entries);
				await fireEvent.click(await screen.findByRole('button', { name: 'Remove plugin…' }));
				await fireEvent.click(within(removeWindow()!).getByRole('button', { name: 'Remove' }));

				await theStoreHas(installed({}));
				expect(removeWindow()).toHaveTextContent('Removing…');
				await theStoreHas(...entries);
				fail();

				await vi.waitFor(() => expect(removeWindow()).toHaveTextContent('so nothing has changed'));
			});

			it('empties the settings of its windows here too, when the user does not keep them', async () => {
				render(App);
				await theStoreHas(...entries);
				await fireEvent.click(await screen.findByRole('button', { name: 'Remove plugin…' }));
				await fireEvent.click(within(removeWindow()!).getByRole('checkbox'));
				pluginRemove.mockImplementationOnce(async () => {
					await theStoreHas(installed({}));
					return null;
				});

				await fireEvent.click(within(removeWindow()!).getByRole('button', { name: 'Remove' }));

				expect(pluginRemove).toHaveBeenCalledExactlyOnceWith('com.alice.jingles', false);
				await vi.waitFor(() => expect(removeWindow()).not.toBeInTheDocument());
				expect(forgetSettings).toHaveBeenCalledExactlyOnceWith('com.alice.jingles');
			});

			it('is as the user left it after a question of the app', async () => {
				render(App);
				await theStoreHas(...entries);
				await fireEvent.click(await screen.findByRole('button', { name: 'Remove plugin…' }));
				await fireEvent.click(within(removeWindow()!).getByRole('checkbox'));

				await theStoreHas(...entries, quitQuestion);
				expect(removeWindow()).not.toBeInTheDocument();
				await theStoreHas(...entries);

				expect(within(removeWindow()!).getByRole('checkbox')).not.toBeChecked();
			});

			it('goes on behind a question of the app, and says it when that fails', async () => {
				let fail = () => {};
				pluginRemove.mockReturnValueOnce(new Promise((_, reject) => (fail = () => reject('full'))));
				vi.spyOn(console, 'warn').mockImplementation(() => {});
				render(App);
				await theStoreHas(...entries);
				await fireEvent.click(await screen.findByRole('button', { name: 'Remove plugin…' }));
				await fireEvent.click(within(removeWindow()!).getByRole('button', { name: 'Remove' }));

				await theStoreHas(...entries, quitQuestion);
				await theStoreHas(...entries);
				expect(removeWindow()).toHaveTextContent('Removing…');
				await theStoreHas(...entries, quitQuestion);
				fail();
				await theStoreHas(...entries);

				await vi.waitFor(() => expect(removeWindow()).toHaveTextContent('so nothing has changed'));
				expect(pluginRemove).toHaveBeenCalledOnce();
			});

			it('is over when the plugin went away behind a question of the app', async () => {
				let finish = () => {};
				pluginRemove.mockReturnValueOnce(new Promise((done) => (finish = () => done(null))));
				render(App);
				await theStoreHas(...entries);
				await fireEvent.click(await screen.findByRole('button', { name: 'Remove plugin…' }));
				await fireEvent.click(within(removeWindow()!).getByRole('checkbox'));
				await fireEvent.click(within(removeWindow()!).getByRole('button', { name: 'Remove' }));

				await theStoreHas(...entries, quitQuestion);
				finish();
				await vi.waitFor(() =>
					expect(forgetSettings).toHaveBeenCalledExactlyOnceWith('com.alice.jingles')
				);
				await theStoreHas(installed({}));

				expect(removeWindow()).not.toBeInTheDocument();
			});

			it('lists only plugins in the menu, and is alone until it is answered', async () => {
				render(App);
				await theStoreHas(...entries);
				await fireEvent.click(screen.getByRole('menuitem', { name: 'Settings' }));
				await fireEvent.click(await screen.findByRole('menuitem', { name: 'Remove plugin' }));
				const submenu = await screen.findByRole('menu', { name: 'Remove plugin' });
				expect(within(submenu).getAllByRole('menuitem')).toHaveLength(1);
				await fireEvent.click(within(submenu).getByRole('menuitem', { name: 'Jingles' }));

				await theStoreHas(...entries, install({ kind: 'asking' }));
				expect(removeWindow()).toBeInTheDocument();
				expect(installWindow()).not.toBeInTheDocument();
				await theStoreHas(...entries, install({ kind: 'asking' }), quitQuestion);
				expect(removeWindow()).not.toBeInTheDocument();
				expect(question()).toBeInTheDocument();
				await theStoreHas(...entries, install({ kind: 'asking' }));

				await fireEvent.click(within(removeWindow()!).getByRole('button', { name: 'Cancel' }));
				expect(removeWindow()).not.toBeInTheDocument();
				expect(within(installWindow()!).getByRole('button', { name: 'Cancel' })).toHaveFocus();
			});
		});
	});
});
