import assert from 'node:assert/strict';
import { after, before, it } from 'node:test';
import { openDialogIds, windowShowsDialog } from './dialogs.ts';
import { describeWithIcecast, mountIsLive } from './icecast.ts';
import {
	assertSteadyStream,
	startStreaming,
	stopStreaming,
	uniqueMount,
	watchStream,
	type StreamingRun
} from './stream.ts';
import { waitUntil } from './wait.ts';

const HOLD_MS = 60_000;
const DIALOG_TIMEOUT_MS = 10_000;
const QUIT_TIMEOUT_MS = 20_000;

/**
 * The thread-isolation case of QA-02 that needs the whole app: nothing on the audio, encode and
 * network path may wait for an open quit dialog. It is the only test that takes a minute, so it
 * has a file of its own, which runs beside the other e2e files.
 */
await describeWithIcecast('the app asked to quit while a live encoder streams', (icecast) => {
	const mount = uniqueMount('hold');
	let streamingRun: StreamingRun;

	before(
		async () => {
			streamingRun = await startStreaming(icecast, mount);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		if (streamingRun) await stopStreaming(streamingRun);
	});

	it(
		'streams on with no lost audio while the quit dialog is open for 60 s',
		{ timeout: HOLD_MS + 60_000 },
		async () => {
			const { app, listener, probe } = streamingRun;
			await app.inspect.call('close_main_window');
			await waitUntil(
				'the quit dialog in the window',
				() => windowShowsDialog(app.ui),
				DIALOG_TIMEOUT_MS
			);

			const samples = await watchStream(listener, probe, HOLD_MS);

			assertSteadyStream(samples);
			assert.equal((await openDialogIds(probe)).length, 1, 'the dialog is not open any more');
			assert.equal(await windowShowsDialog(app.ui), true);
		}
	);

	it('hangs up the stream once the user confirms the quit', async () => {
		const { app, probe } = streamingRun;
		const dialogIds = await openDialogIds(probe);
		assert.equal(dialogIds.length, 1, 'the quit dialog of the first test is not open');
		const [dialogId] = dialogIds;

		await app.inspect.call('rpc', { command: 'dialog_answer', args: { dialogId, choice: 'quit' } });

		await waitUntil(
			`${mount} to go away`,
			async () => !(await mountIsLive(icecast, mount)),
			QUIT_TIMEOUT_MS
		);
	});
});
