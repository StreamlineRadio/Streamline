import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, it } from 'node:test';
import { readStats } from './health.ts';
import { describeWithIcecast, shownTitle } from './icecast.ts';
import { taggedSilentWav } from './silent-wav.ts';
import { moved, placements, slotText, type Placement } from './status-bar.ts';
import {
	assertSteadyStream,
	deletePassword,
	readLogs,
	startStream,
	startStreaming,
	stopStreaming,
	uniqueMount,
	watchStall,
	watchStream,
	type StreamingRun
} from './stream.ts';
import { waitUntil } from './wait.ts';

const STALL_MS = 10_000;
const SONG_SECONDS = 120;
const SLOW_SINK_KBPS = 16;
const REFUSED_TIMEOUT_MS = 20_000;
/** What the stream crate says of a password the server refuses. */
const REFUSAL = 'the server refused the user name or password';
/** The byte ring of an encoder holds 30 s of audio, so the first byte drops after that. */
const DROPOUTS_TIMEOUT_MS = 90_000;

const REFUSED_ENCODER = 'refused';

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

	it('shows the listeners the title of each song that plays, and keeps it out of the logs', async () => {
		const { app } = streamingRun;
		const layout = await app.inspect.call<{ instances: { id: string; moduleId: string }[] }>(
			'rpc',
			{ command: 'layout_active', args: {} }
		);
		const deck = layout.instances.find((instance) => instance.moduleId === 'streamline.deck');
		assert.ok(deck, 'the layout has no deck');

		for (const title of ['First Song', 'Next Song']) {
			const song = path.join(app.dataDir, `${title}.wav`);
			await writeFile(song, taggedSilentWav(SONG_SECONDS, title, 'Test Artist'));
			// The deck only loads a file that was dropped on the app.
			await app.inspect.call('drop_files', { paths: [song] });
			await app.inspect.call('rpc', {
				command: 'deck_load_file',
				args: { deckId: deck.id, path: song, playNow: true }
			});
			await waitUntil(
				`Icecast to show ${title}`,
				async () => (await shownTitle(icecast, mount)) === `Test Artist - ${title}`
			);
		}

		assert.ok(!(await readLogs(app.dataDir)).includes('Test Artist'));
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
			await startStream(
				app.inspect,
				icecast,
				uniqueMount('refused'),
				refusedPassword,
				REFUSED_ENCODER
			);
			logs = await waitUntil(
				'the app to log the refusal',
				async () => {
					const text = await readLogs(app.dataDir);
					return text.includes(REFUSAL) && text;
				},
				REFUSED_TIMEOUT_MS
			);
		} finally {
			await deletePassword(app.inspect, REFUSED_ENCODER);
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
