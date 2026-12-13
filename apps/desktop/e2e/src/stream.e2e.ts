import assert from 'node:assert/strict';
import { readdir, readFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, it } from 'node:test';
import { readStats } from './health.ts';
import { describeWithIcecast } from './icecast.ts';
import {
	assertSteadyStream,
	startStreaming,
	stopStreaming,
	uniqueMount,
	watchStall,
	watchStream,
	type Run
} from './stream.ts';
import { waitUntil } from './wait.ts';

const STALL_MS = 10_000;
const SLOW_SINK_KBPS = 16;
/** The byte ring of an encoder holds 30 s of audio, so the first byte drops after that. */
const DROPOUTS_TIMEOUT_MS = 90_000;

const readLogs = async (dataDir: string): Promise<string> => {
	const logsDir = path.join(dataDir, 'logs');
	const files = (await readdir(logsDir)).filter((file) => file.endsWith('.log'));
	const logs = await Promise.all(files.map((file) => readFile(path.join(logsDir, file), 'utf8')));
	return logs.join('\n');
};

/** Stalls from inside the app, with an encoder that streams to a real Icecast. */
await describeWithIcecast('the app with a live encoder', (icecast) => {
	const mount = uniqueMount('live');
	let run: Run;

	before(
		async () => {
			run = await startStreaming(icecast, mount);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		if (run) await stopStreaming(run);
	});

	it('streams to the mount of its config with no lost audio', async () => {
		const { listener, probe } = run;

		assertSteadyStream(await watchStream(listener, probe, 5_000));
	});

	it('stays connected with no lost audio while the main thread is stalled for 10 s', async () => {
		const { app, listener, probe } = run;
		await app.inspect.call('stall_main_thread', { ms: STALL_MS });

		// A command runs on the main thread, so it can't answer before the stall is over.
		const samples = await watchStall(
			listener,
			probe,
			STALL_MS,
			app.inspect.call('rpc', { command: 'app_version' })
		);

		assertSteadyStream(samples);
	});

	it('stays connected with no lost audio while the DB writer is stalled for 10 s', async () => {
		const { app, listener, probe } = run;
		await app.inspect.call('stall_db_writer', { ms: STALL_MS });

		// A setting is committed before the store publishes it, and the commit waits behind the stall.
		const samples = await watchStall(
			listener,
			probe,
			STALL_MS,
			app.inspect.call('rpc', {
				command: 'settings_set',
				args: { key: 'audio.bufferFrames', value: 512 }
			})
		);

		assertSteadyStream(samples);
	});

	it('writes no password to its logs', async () => {
		const { app } = run;

		const logs = await readLogs(app.dataDir);

		assert.match(logs, /encoder started/, 'the log has no line of the stream');
		assert.ok(!logs.includes(icecast.sourcePassword), 'the password is in the logs');
	});
});

await describeWithIcecast('the app with a live encoder whose sink falls behind', (icecast) => {
	const mount = uniqueMount('slow');
	let run: Run;

	before(
		async () => {
			run = await startStreaming(icecast, mount, (app) =>
				app.inspect.call('slow_sink', { kbps: SLOW_SINK_KBPS })
			);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		if (run) await stopStreaming(run);
	});

	it(
		'counts the bytes it drops as dropouts.net and keeps the stream connected',
		{ timeout: DROPOUTS_TIMEOUT_MS + 30_000 },
		async () => {
			const { listener, probe } = run;

			await waitUntil(
				'dropouts.net to go up',
				async () => Number((await readStats(probe)).health.encoderDropoutsNet) > 0,
				DROPOUTS_TIMEOUT_MS
			);

			assert.equal(listener.hasEnded, false, 'Icecast hung up on the listener');
		}
	);
});
