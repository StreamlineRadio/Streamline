import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { isRecord, type DevInspect } from './dev-inspect.ts';
import { waitUntil } from './wait.ts';
import { killWebProcesses } from './webprocess.ts';

const SHELL_TIMEOUT_MS = 30_000;
const STORE_TIMEOUT_MS = 10_000;
const DIALOGS = { instance: 'host', interface: 'streamline:dialogs@1', field: 'open' };

const openDialogCount = async (inspect: DevInspect): Promise<number> => {
	const entries = await inspect.call<unknown[]>('store_dump');
	const dialogs = entries.find(
		(entry) =>
			isRecord(entry) &&
			entry.instance === DIALOGS.instance &&
			entry.interface === DIALOGS.interface
	);
	const open = isRecord(dialogs) && isRecord(dialogs.state) ? dialogs.state[DIALOGS.field] : [];
	return Array.isArray(open) ? open.length : 0;
};

const quitDialogIsShown = (app: RunningApp): Promise<boolean> =>
	app.ui.executeScript<boolean>('return document.querySelector("[role=dialog]") !== null');

// Only WebKitGTK has the hook for a crashed web process so far.
describe(
	'the app when its web process crashes while it asks to quit',
	{ skip: process.platform !== 'linux' },
	() => {
		let app: RunningApp;

		before(
			async () => {
				app = await startApp({ environment: { STREAMLINE_AUDIO_BACKEND: 'null' } });
				await waitUntil(
					'the heading',
					async () => (await app.ui.text('h1')) === 'Streamline',
					SHELL_TIMEOUT_MS
				);
			},
			{ timeout: 120_000 }
		);

		after(async () => {
			await app?.stop();
		});

		it('counts the crash as Cancel, so the window can ask again', async () => {
			await app.inspect.call('set_on_air', { encoderId: 'main', onAir: true });
			await app.inspect.call('close_main_window');
			await waitUntil(
				'the quit dialog in the window',
				() => quitDialogIsShown(app),
				STORE_TIMEOUT_MS
			);

			assert.ok((await killWebProcesses(app.dataDir)) > 0, 'found no web process to kill');

			await app.inspect.call('wait_for', { ...DIALOGS, equals: [], timeoutMs: STORE_TIMEOUT_MS });
			// A quit that is still being asked would be ignored, and open no dialog.
			await app.inspect.call('close_main_window');
			await waitUntil(
				'the dialog of the second close',
				async () => (await openDialogCount(app.inspect)) === 1,
				STORE_TIMEOUT_MS
			);
		});
	}
);
