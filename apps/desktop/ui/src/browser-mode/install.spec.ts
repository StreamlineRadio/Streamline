import { Channel, invoke } from '@tauri-apps/api/core';
import { clearMocks } from '@tauri-apps/api/mocks';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { commands, type LiveValue, type StoreMessage } from '../lib/bindings';
import { installBrowserMode, mockCommands } from './install';
import { createScriptedStore, type StoreScript } from './scripted-store';

const DECK = 'streamline:deck@1';

const script: StoreScript = {
	entries: [{ instance: 'deck-a', interface: DECK, state: { isPlaying: false } }],
	steps: [
		{
			atMs: 100,
			kind: 'patch',
			instance: 'deck-a',
			interface: DECK,
			changes: { isPlaying: true }
		},
		{
			atMs: 200,
			kind: 'live',
			values: [{ instance: 'deck-a', interface: DECK, field: 'position', value: 0.2 }]
		}
	]
};

function snakeCase(name: string): string {
	return name.replace(/[A-Z]/g, (letter) => `_${letter.toLowerCase()}`);
}

describe('browser mode', () => {
	afterEach(() => {
		clearMocks();
		vi.useRealTimers();
	});

	it('answers the generated commands without Tauri', async () => {
		installBrowserMode(script);

		await expect(commands.appVersion()).resolves.toBe('browser');
	});

	it('streams the scripted store over the store channels', async () => {
		vi.useFakeTimers();
		installBrowserMode(script);
		const messages: StoreMessage[] = [];
		const live: LiveValue[][] = [];

		await commands.storeSubscribe(
			new Channel((message) => messages.push(message)),
			new Channel((values) => live.push(values))
		);
		vi.advanceTimersByTime(200);

		expect(messages.map((message) => [message.kind, message.seq])).toEqual([
			['snapshot', 0],
			['patch', 1]
		]);
		expect(live).toEqual([
			[{ instance: 'deck-a', interface: DECK, field: 'position', value: 0.2 }]
		]);
	});

	it('mocks every generated command', () => {
		const mocked = Object.keys(mockCommands(createScriptedStore(script)));

		expect(mocked.sort()).toEqual(Object.keys(commands).map(snakeCase).sort());
	});

	it('rejects a command it has no mock for, by name', async () => {
		installBrowserMode(script);

		await expect(invoke('no_such_command')).rejects.toThrow('no_such_command');
	});
});
