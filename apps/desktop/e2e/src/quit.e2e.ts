import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { DIALOGS, openDialogIds, windowShowsDialog } from './dialogs.ts';
import { waitUntil } from './wait.ts';
import { killWebProcesses } from './webprocess.ts';

const SHELL_TIMEOUT_MS = 30_000;
const STORE_TIMEOUT_MS = 10_000;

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
					'the menu bar',
					async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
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
				() => windowShowsDialog(app.ui),
				STORE_TIMEOUT_MS
			);

			assert.ok((await killWebProcesses(app.dataDir)) > 0, 'found no web process to kill');

			await app.inspect.call('wait_for', { ...DIALOGS, equals: [], timeoutMs: STORE_TIMEOUT_MS });
			// The app opens the page again, which closes the dialogs too, also one that was just asked.
			await waitUntil(
				'the page to come back',
				// Not through WebDriver, whose session ended with the web process.
				() =>
					app.inspect.call<boolean>('eval', {
						script: `document.querySelector('[role="menubar"]') !== null`
					}),
				SHELL_TIMEOUT_MS
			);
			await app.inspect.call('close_main_window');
			await waitUntil(
				'the dialog of the second close',
				async () => (await openDialogIds(app.inspect)).length === 1,
				STORE_TIMEOUT_MS
			);
		});
	}
);
