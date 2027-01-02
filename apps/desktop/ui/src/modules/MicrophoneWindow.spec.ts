import { fireEvent, render, screen } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ModuleInstance, StoreMessage } from '../lib/bindings';
import { HostStore } from '../lib/store.svelte';
import type { WindowSaves } from '../windows/window-settings';
import MicrophoneWindow from './MicrophoneWindow.svelte';

const { commands, channels } = vi.hoisted(() => ({
	commands: {
		storeSubscribe: vi.fn(),
		storeAck: vi.fn(),
		microphonePttDown: vi.fn(),
		microphonePttUp: vi.fn(),
		microphoneLock: vi.fn()
	},
	channels: [] as Array<{ onmessage: (payload: unknown) => void }>
}));

vi.mock('../lib/bindings', () => ({ commands }));
vi.mock('@tauri-apps/api/core', () => ({
	Channel: class {
		onmessage: (payload: unknown) => void = () => {};
		constructor() {
			channels.push(this);
		}
	}
}));

const MICROPHONE = 'streamline:microphone@1';

const microphone = {
	isLive: false,
	isLocked: false,
	status: 'open',
	inputDevice: { id: 'pipewire:desk', name: 'Desk' },
	channel: { left: 0, right: 0 },
	channelCount: 1,
	bufferFrames: 256,
	level: { peak: [0, 0], rms: [0, 0] }
};
const inputs = [
	{ id: 'pipewire:desk', name: 'Desk', isDefault: true },
	{ id: 'pipewire:headset', name: 'Headset', isDefault: false }
];

/** What the microphone of the window is heard in. */
const edge = (port: string, node: string, to: string) => ({
	from: { node: 'mic-a', port },
	to: { node, port: to },
	origin: 'auto',
	targetKind: 'role'
});
const onAir = edge('out', 'host', 'master');
const output = (status: string) => ({
	instance: 'output-a',
	interface: 'streamline:local-output@1',
	state: { deviceId: 'pipewire:speakers', deviceName: 'Speakers', status, volume: 1 }
});

async function connectedStore(edges: unknown[] = [onAir], ...others: object[]) {
	const store = new HostStore();
	await store.connect();
	const entries = [
		{ instance: 'mic-a', interface: MICROPHONE, state: microphone },
		{ instance: 'audio-devices', interface: 'streamline:audio-devices@1', state: { inputs } },
		{ instance: 'routing', interface: 'streamline:routing@1', state: { edges } },
		...others
	];
	channels.at(-1)?.onmessage({
		messages: [{ kind: 'snapshot', epoch: 1, seq: 1, entries } as StoreMessage],
		live: []
	});
	return store;
}

const saveSettings = vi.fn<WindowSaves['saveSettings']>();

const renderWindow = (store: HostStore, settings: object = {}) =>
	render(MicrophoneWindow, {
		store,
		moduleWindow: { id: 'mic-a', settingsJson: JSON.stringify(settings) } as ModuleInstance,
		saves: { saveSettings } as unknown as WindowSaves
	});

const talkButton = () => screen.getByRole('button', { name: 'Hold to talk' });
const pointer = { pointerId: 1, button: 0, buttons: 1 };
const settled = () => new Promise((resolve) => setTimeout(resolve));

describe('MicrophoneWindow', () => {
	beforeEach(() => {
		channels.length = 0;
		saveSettings.mockReset().mockResolvedValue(undefined);
		for (const command of Object.values(commands)) {
			command.mockReset();
			command.mockResolvedValue(null);
		}
	});

	it('talks over its own microphone while the button is held', async () => {
		renderWindow(await connectedStore());

		await fireEvent.pointerDown(talkButton(), pointer);
		await settled();
		expect(commands.microphonePttDown).toHaveBeenCalledExactlyOnceWith('mic-a');
		expect(commands.microphonePttUp).not.toHaveBeenCalled();

		await fireEvent.pointerUp(talkButton(), pointer);
		await settled();
		expect(commands.microphonePttUp).toHaveBeenCalledExactlyOnceWith('mic-a');
	});

	it('lets go only after the host has heard of the press, or it would stay on air', async () => {
		let heard: (answer: null) => void = () => {};
		commands.microphonePttDown.mockReturnValue(new Promise((resolve) => (heard = resolve)));
		renderWindow(await connectedStore());

		await fireEvent.pointerDown(talkButton(), pointer);
		await fireEvent.pointerUp(talkButton(), pointer);
		await settled();
		expect(commands.microphonePttUp).not.toHaveBeenCalled();

		heard(null);
		await settled();
		expect(commands.microphonePttUp).toHaveBeenCalledOnce();
	});

	it('lets go after a press that the host refused', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		commands.microphonePttDown.mockRejectedValue({ kind: 'noDevice' });
		renderWindow(await connectedStore());

		await fireEvent.pointerDown(talkButton(), pointer);
		await fireEvent.pointerUp(talkButton(), pointer);
		await settled();

		expect(commands.microphonePttUp).toHaveBeenCalledOnce();
		warn.mockRestore();
	});

	it('goes off air when the window goes while the button is held', async () => {
		const { unmount } = renderWindow(await connectedStore());
		await fireEvent.pointerDown(talkButton(), pointer);

		unmount();
		await settled();

		expect(commands.microphonePttUp).toHaveBeenCalledExactlyOnceWith('mic-a');
	});

	it('locks its microphone', async () => {
		renderWindow(await connectedStore());

		await fireEvent.click(screen.getByRole('button', { name: /^Stay live/ }));
		await settled();

		expect(commands.microphoneLock).toHaveBeenCalledExactlyOnceWith('mic-a', true);
	});

	it('saves the microphone that the user picks', async () => {
		renderWindow(await connectedStore());

		await fireEvent.change(screen.getByRole('combobox'), { target: { value: 'pipewire:headset' } });

		expect(saveSettings).toHaveBeenCalledExactlyOnceWith({ deviceId: 'pipewire:headset' });
	});

	it('says that it has no audio engine', async () => {
		const store = new HostStore();
		await store.connect();
		renderWindow(store);

		expect(screen.getByRole('status')).toHaveTextContent('No audio engine');
	});

	describe('for a user who wants to hear himself', () => {
		const heard = edge('monitor', 'output-a', 'in');

		it.each<[string, object, unknown[], string]>([
			['there is no Local Output', {}, [onAir], 'there is no Local Output'],
			['the one he picked is closed', { monitorOutput: 'x' }, [onAir], 'is closed']
		])('says that %s', async (_what, settings, edges, text) => {
			renderWindow(await connectedStore(edges), { selfMonitor: true, ...settings });

			expect(screen.getByRole('status')).toHaveTextContent(text);
		});

		it('says that his Local Output has no device', async () => {
			const store = await connectedStore([onAir, heard], output('missing'));
			renderWindow(store, { selfMonitor: true });

			expect(screen.getByRole('status')).toHaveTextContent('that Local Output has no device');
		});

		it('says nothing of it when he can, and before the host has connected the window', async () => {
			const { unmount } = renderWindow(await connectedStore([onAir, heard], output('open')), {
				selfMonitor: true
			});
			expect(screen.getByRole('status')).toHaveTextContent('Off air.');
			unmount();

			renderWindow(await connectedStore([]), { selfMonitor: true });
			expect(screen.getByRole('status')).toHaveTextContent('Off air.');
		});
	});
});
