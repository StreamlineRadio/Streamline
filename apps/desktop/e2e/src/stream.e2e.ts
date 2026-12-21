import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { readdir, readFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, it } from 'node:test';
import { readStats } from './health.ts';
import { describeWithIcecast } from './icecast.ts';
import { moved, placements, slotText, type Placement } from './status-bar.ts';
import {
	assertSteadyStream,
	deletePassword,
	startStream,
	startStreaming,
	stopStreaming,
	storePassword,
	uniqueMount,
	watchStall,
	watchStream,
	type StreamIdentity,
	type StreamingRun
} from './stream.ts';
import { waitUntil } from './wait.ts';

const STALL_MS = 10_000;
const SLOW_SINK_KBPS = 16;
const REFUSED_TIMEOUT_MS = 20_000;
/** What the stream crate says of a password the server refuses. */
const REFUSAL = 'the server refused the user name or password';
/** The byte ring of an encoder holds 30 s of audio, so the first byte drops after that. */
const DROPOUTS_TIMEOUT_MS = 90_000;

const readLogs = async (dataDir: string): Promise<string> => {
	const logsDir = path.join(dataDir, 'logs');
	const files = await readdir(logsDir).catch((err: unknown) => {
		throw new Error(`the app has no logs folder at ${logsDir}`, { cause: err });
	});
	const logs = await Promise.all(
		files
			.filter((file) => file.endsWith('.log'))
			.map((file) => readFile(path.join(logsDir, file), 'utf8'))
	);
	assert.ok(logs.length > 0, `the logs folder ${logsDir} has no log file`);
	return logs.join('\n');
};

const REFUSED_STREAM: StreamIdentity = { encoderId: 'refused', secretRef: 'encoder:refused' };

/** Stalls from inside the app, with an encoder that streams to a real Icecast. */
await describeWithIcecast('the app with a live encoder', (icecast) => {
	const mount = uniqueMount('live');
	let streamingRun: StreamingRun;
	let statusBarBeforeStream: Placement[];

	before(
		async () => {
			streamingRun = await startStreaming(icecast, mount, async (app) => {
				statusBarBeforeStream = await placements(app);
			});
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		if (streamingRun) await stopStreaming(streamingRun);
	});

	it('shows ON AIR and the live encoder in the status bar, with nothing moved but the count', async () => {
		const { app } = streamingRun;

		await waitUntil(
			'ON AIR and the live encoder in the status bar',
			async () =>
				(await slotText(app, 'on-air-label')) === 'ON AIR' &&
				(await slotText(app, 'encoders')) === '1 encoder active'
		);

		assert.deepEqual(moved(statusBarBeforeStream, await placements(app), ['encoders']), []);
	});

	it('streams to the mount of its config with no lost audio', async () => {
		const { listener, probe } = streamingRun;

		assertSteadyStream(await watchStream(listener, probe, 5_000));
	});

	it('stays connected with no lost audio while the main thread is stalled for 10 s', async () => {
		const { app, listener, probe } = streamingRun;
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
		const { app, listener, probe } = streamingRun;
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

	it('writes no password to its logs, also when the server refuses one', async () => {
		const { app } = streamingRun;
		// The test server only takes its own password, so a unique one is refused. It is a second
		// stream, and the first one keeps its live mount.
		const refusedPassword = `hackme-${process.pid}-${randomBytes(4).toString('hex')}`;

		let logs: string;
		try {
			await storePassword(app.inspect, refusedPassword, REFUSED_STREAM);
			await startStream(app.inspect, icecast, uniqueMount('refused'), REFUSED_STREAM);
			logs = await waitUntil(
				'the app to log the refusal',
				async () => {
					const text = await readLogs(app.dataDir);
					return text.includes(REFUSAL) && text;
				},
				REFUSED_TIMEOUT_MS
			);
		} finally {
			await deletePassword(app.inspect, REFUSED_STREAM);
		}

		assert.match(logs, /encoder started/, 'the log has no line of the stream');
		assert.ok(!logs.includes(refusedPassword), 'the refused password is in the logs');
		assert.ok(!logs.includes(icecast.sourcePassword), 'the password of the stream is in the logs');
	});
});

await describeWithIcecast('the app with a live encoder whose sink falls behind', (icecast) => {
	const mount = uniqueMount('slow');
	let streamingRun: StreamingRun;

	before(
		async () => {
			streamingRun = await startStreaming(icecast, mount, (app) =>
				app.inspect.call('slow_sink', { kbps: SLOW_SINK_KBPS })
			);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		if (streamingRun) await stopStreaming(streamingRun);
	});

	it(
		'counts the bytes it drops as dropouts.net and keeps the stream connected',
		{ timeout: DROPOUTS_TIMEOUT_MS + 30_000 },
		async () => {
			const { listener, probe } = streamingRun;

			await waitUntil(
				'dropouts.net to go up',
				async () => Number((await readStats(probe)).health.encoderDropoutsNet) > 0,
				DROPOUTS_TIMEOUT_MS
			);

			assert.equal(listener.hasEnded, false, 'Icecast hung up on the listener');
		}
	);
});
