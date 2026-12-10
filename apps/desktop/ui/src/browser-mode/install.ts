import type { InvokeArgs } from '@tauri-apps/api/core';
import { mockIPC } from '@tauri-apps/api/mocks';
import type { commands } from '../lib/bindings';
import { demoScript } from './demo-script';
import { createScriptedStore, type ScriptedStore, type StoreScript } from './scripted-store';

type Commands = typeof commands;
type StoreSubscribeArgs = {
	onMessage: Parameters<Commands['storeSubscribe']>[0];
	onLive: Parameters<Commands['storeSubscribe']>[1];
};

/** A mock for every command in the generated bindings, keyed by its Rust name. */
export function mockCommands(store: ScriptedStore): Record<string, (args?: InvokeArgs) => unknown> {
	return {
		app_version: (): Awaited<ReturnType<Commands['appVersion']>> => 'browser',
		store_subscribe: (args) => {
			const { onMessage, onLive } = args as StoreSubscribeArgs;
			store.subscribe(
				(message) => onMessage.onmessage(message),
				(values) => onLive.onmessage(values)
			);
		}
	};
}

/** Answers every Tauri command in the page with a mock, and plays `script` through the store. */
export function installBrowserMode(script: StoreScript = demoScript) {
	const store = createScriptedStore(script);
	const mocks = mockCommands(store);
	mockIPC((command, args) => {
		if (!Object.hasOwn(mocks, command)) {
			throw new Error(`Browser mode has no mock for the ${command} command`);
		}
		return mocks[command](args);
	});
	store.play();
}
