import { fireEvent, render, screen } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { StoreMessage } from '../lib/bindings';
import { HostStore } from '../lib/store.svelte';
import type { PageSettings } from '../windows/window-settings';
import LocalOutputSettings from './LocalOutputSettings.svelte';

const { commands, channels } = vi.hoisted(() => ({
	commands: {
		storeSubscribe: vi.fn(),
		storeAck: vi.fn(),
		outputSetDelay: vi.fn(),
		outputTryDelay: vi.fn()
	},
	channels: [] as Array<{ onmessage: (payload: unknown) => void }>
}));

vi.mock('../lib/bindings', () => ({ commands, LONGEST_OUTPUT_DELAY_MS: 500 }));
vi.mock('@tauri-apps/api/core', () => ({
	Channel: class {
		onmessage: (payload: unknown) => void = () => {};
		constructor() {
			channels.push(this);
		}
	}
}));

const output = { deviceId: 'pipewire:a', deviceName: 'A', status: 'open', volume: 1, delayMs: 9 };

async function openSettings(state: Record<string, unknown> | undefined = output) {
	const store = new HostStore();
	await store.connect();
	const entries = state
		? [{ instance: 'output-a', interface: 'streamline:local-output@1', state }]
		: [];
	const snapshot = { kind: 'snapshot', epoch: 1, seq: 1, entries } as StoreMessage;
	channels.at(-1)?.onmessage({ messages: [snapshot], live: [] });
	const settings = { setUnsaved: vi.fn(), close: vi.fn() } as unknown as PageSettings;
	const rendered = render(LocalOutputSettings, { windowId: 'output-a', store, settings });
	return { ...rendered, settings };
}

const slider = () => screen.getByRole('slider', { name: 'Delay' }) as HTMLInputElement;
const slideTo = (value: string) => fireEvent.input(slider(), { target: { value } });
const press = (name: string) => fireEvent.click(screen.getByRole('button', { name }));
const tried = () => commands.outputTryDelay.mock.calls;
const settled = () => new Promise((resolve) => setTimeout(resolve));

describe('LocalOutputSettings', () => {
	beforeEach(() => {
		channels.length = 0;
		for (const command of Object.values(commands)) {
			command.mockReset();
			command.mockResolvedValue(null);
		}
	});

	it('plays at the delay of the slider while it moves, and at the saved one after Cancel', async () => {
		const { settings, unmount } = await openSettings();
		expect(slider().value).toBe('9');
		expect(slider().max).toBe('500');

		await slideTo('20');
		await slideTo('21');
		await settled();
		expect(tried()).toEqual([
			['output-a', 20],
			['output-a', 21]
		]);
		expect(settings.setUnsaved).toHaveBeenLastCalledWith(true);
		await press('Cancel');

		expect(settings.setUnsaved).toHaveBeenLastCalledWith(false);
		expect(settings.close).toHaveBeenCalledOnce();
		unmount();
		await settled();
		expect(tried().at(-1)).toEqual(['output-a', null]);
		expect(commands.outputSetDelay).not.toHaveBeenCalled();
	});

	it('saves the delay and then closes', async () => {
		const { settings } = await openSettings();
		await slideTo('20');

		await press('Save');
		await settled();

		expect(commands.outputSetDelay).toHaveBeenCalledExactlyOnceWith('output-a', 20);
		expect(settings.setUnsaved).toHaveBeenLastCalledWith(false);
		expect(settings.close).toHaveBeenCalledOnce();
	});

	it('stays open with the delay when the host did not save it', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		commands.outputSetDelay.mockRejectedValue({ kind: 'noEngine' });
		const { settings } = await openSettings();
		await slideTo('20');

		await press('Save');
		await settled();

		expect(screen.getByRole('alert')).toHaveTextContent("Couldn't save the delay. Try again.");
		expect(settings.close).not.toHaveBeenCalled();
		expect(slider().value).toBe('20');
		warn.mockRestore();
	});

	it('keeps the delay that the user tries when the output goes, as the dialog is there a little longer', async () => {
		await openSettings();
		await slideTo('20');

		const removed = { kind: 'removed', epoch: 1, seq: 2, instance: 'output-a' };
		const messages = [{ ...removed, interface: 'streamline:local-output@1' }];
		channels.at(-1)?.onmessage({ messages, live: [] });
		await settled();

		expect(slider().value).toBe('20');
	});

	it('sends one delay at a time, so an older one never comes last', async () => {
		const answers: (() => void)[] = [];
		commands.outputTryDelay.mockImplementation(
			() => new Promise<void>((resolve) => answers.push(resolve))
		);
		const { unmount } = await openSettings();

		await slideTo('20');
		await slideTo('21');
		unmount();
		await settled();
		expect(tried()).toEqual([['output-a', 20]]);

		for (const count of [2, 3]) {
			answers.at(-1)!();
			await settled();
			expect(tried()).toHaveLength(count);
		}
		expect(tried().at(-1)).toEqual(['output-a', null]);
	});
});
