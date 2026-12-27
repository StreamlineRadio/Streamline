import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import type { RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { readStats } from './health.ts';
import { describeWithIcecast } from './icecast.ts';
import { canRunSoundServer, OUTPUT_NAME, SoundServer } from './sound-server.ts';
import {
	BYTES_PER_SECOND,
	MAX_GAP_MS,
	startStreaming,
	stopStreaming,
	uniqueMount,
	type StreamingRun
} from './stream.ts';
import { listenForBreaks } from './tone-breaks.ts';
import { toneWav } from './tone-wav.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
/** Longer than the test takes: the tone may not end while the stream is heard. */
const TONE_SECONDS = 120;
/** How much of the stream is heard on each clock. */
const HEARD_SECONDS = 2;
/** The app looks for a lost output after 1, 2, 4 and 8 s, and opens it at the first look that finds it. */
const RETURN_TIMEOUT_MS = 20_000;
const BLOCK_MS = 256 / 48;
/** A CI runner made 10 in one run. Together they may not be a longer gap than a listener may wait. */
const MAX_LATE_BLOCKS = MAX_GAP_MS / BLOCK_MS;
/** A late block is 5 ms of silence. It can lie across two windows of 25 ms, and the tone jumps after it. */
const BREAKS_PER_LATE_BLOCK = 3;

const instance = (id: string, moduleId: string, y: number, height: number) => ({
	id,
	moduleId,
	title: id,
	x: 40,
	y,
	width: 420,
	height,
	zIndex: 1,
	minimized: false,
	settingsJson: '{}'
});

const hasSoundServer = await canRunSoundServer();

/**
 * The clock case of QA-02 (#576): the output device is the engine's clock, and it goes away on air.
 * The device is the one of a private sound server, so it plays for nobody.
 */
await describeWithIcecast('the app with a live encoder', (icecast) => {
	describe('and an output device as its clock', { skip: !hasSoundServer }, () => {
		const mount = uniqueMount('clock');
		let soundServer: SoundServer;
		let streamingRun: StreamingRun;
		let lateBlocksBefore: number;

		const engineClock = async () => (await readStats(streamingRun.probe)).engine.clock;

		const outputStatus = async (): Promise<unknown> => {
			const entries = await streamingRun.probe.call<unknown[]>('store_dump');
			const output = entries.find(
				(entry) => isRecord(entry) && entry.interface === 'streamline:local-output@1'
			);
			return isRecord(output) && isRecord(output.state) ? output.state.status : undefined;
		};

		const statusLine = () =>
			streamingRun.app.ui.executeScript<string>(
				`return document.querySelector('[data-testid="local-output-status"]').textContent.trim()`
			);

		/** Waits until the listener has heard a few more seconds, in the time they take. */
		const hearMore = async (): Promise<void> => {
			const { listener } = streamingRun;
			const bytes = listener.bytes + HEARD_SECONDS * BYTES_PER_SECOND;
			await waitUntil('the stream to go on', async () => listener.bytes >= bytes);
			assert.equal(listener.hasEnded, false, 'Icecast hung up on the listener');
		};

		/** Plays the tone on the output of the sound server, before the stream starts. */
		const playTone = async (app: RunningApp): Promise<void> => {
			const { engine } = await readStats(app.inspect);
			// Nothing may play when this is another device: it could be one that someone hears.
			assert.equal(engine.outputDevice, `pipewire:${OUTPUT_NAME}`);
			await app.inspect.call('rpc', {
				command: 'layout_save',
				args: {
					layout: {
						id: 'main',
						name: 'Main',
						isActive: true,
						createdAt: 0,
						updatedAt: 0,
						instances: [
							instance('deck-a', 'streamline.deck', 40, 200),
							instance('local-output-a', 'streamline.local-output', 260, 160)
						]
					}
				}
			});
			await app.ui.reload();
			await waitUntil(
				'the local output window',
				() =>
					app.ui.executeScript<boolean>(
						`return document.querySelector('[data-testid="local-output-status"]') !== null`
					),
				SHELL_TIMEOUT_MS
			);
			const song = path.join(app.dataDir, 'tone.wav');
			await writeFile(song, toneWav(TONE_SECONDS));
			// The deck only loads a file that was dropped on the app.
			await app.inspect.call('drop_files', { paths: [song] });
			await app.inspect.call('rpc', {
				command: 'deck_load_file',
				args: { deckId: 'deck-a', path: song, playNow: true }
			});
			await app.inspect.call('wait_for', {
				instance: 'deck-a',
				interface: 'streamline:deck@1',
				field: 'isPlaying',
				equals: true,
				timeoutMs: 10_000
			});
			lateBlocksBefore = Number((await readStats(app.inspect)).engine.lateBlocks);
		};

		const playsOnDevice = async (): Promise<void> => {
			await waitUntil(
				'the output to play',
				async () => (await outputStatus()) === 'open',
				RETURN_TIMEOUT_MS
			);
			await waitUntil('the device as the clock', async () => (await engineClock()) === 'device');
			await waitUntil('an empty status line', async () => (await statusLine()) === '');
			await hearMore();
		};

		const playsNowhere = async (): Promise<void> => {
			await waitUntil('the timer as the clock', async () => (await engineClock()) === 'timer');
			await waitUntil('the output to go', async () => (await outputStatus()) === 'missing');
			await waitUntil(
				'the status line',
				async () => (await statusLine()) === 'Device missing. The stream keeps going.'
			);
			await hearMore();
			assert.equal(await engineClock(), 'timer');
			assert.equal(await outputStatus(), 'missing');
		};

		before(
			async () => {
				soundServer = await SoundServer.start();
				streamingRun = await startStreaming(icecast, mount, playTone, soundServer.appEnvironment);
			},
			{ timeout: 120_000 }
		);

		after(async () => {
			if (streamingRun) await stopStreaming(streamingRun);
			await soundServer?.stop();
		});

		it('goes on with the timer when the device fails, and plays on it again once it is back', async () => {
			await playsOnDevice();

			await streamingRun.probe.call('drop_device', { id: `pipewire:${OUTPUT_NAME}` });
			// The app looks for an output after 1 s. Without this it would find the same one.
			await soundServer.unplug();
			await playsNowhere();

			await soundServer.plugIn();
			await playsOnDevice();
		});

		it('does the same when the device goes away without an error', async () => {
			await soundServer.unplug();
			await playsNowhere();

			await soundServer.plugIn();
			await playsOnDevice();
		});

		it('gave the listener the tone all the while, without a gap or a jump', async (test) => {
			const { listener, probe } = streamingRun;
			const { engine, health } = await readStats(probe);
			const longestWaitMs = listener.takeLongestGapMs();
			const heardTone = await listenForBreaks(listener.heard);
			const lateBlocks = Number(engine.lateBlocks) - lateBlocksBefore;
			test.diagnostic(JSON.stringify({ ...heardTone, longestWaitMs, lateBlocks }));

			assert.equal(health.encoderDropoutsPcm, 0);
			assert.equal(health.encoderDropoutsNet, 0);
			assert.ok(longestWaitMs < MAX_GAP_MS, `the listener waited ${longestWaitMs} ms`);
			// Without real-time priority a few late blocks are expected, and each is silence in the stream.
			const allowedLateBlocks = Number(health.realtimeFallbacks) > 0 ? MAX_LATE_BLOCKS : 0;
			assert.ok(lateBlocks <= allowedLateBlocks, `${lateBlocks} blocks were late`);
			const allowedBreaks = lateBlocks * BREAKS_PER_LATE_BLOCK;
			assert.ok(heardTone.breaks.length <= allowedBreaks, JSON.stringify(heardTone.breaks));
		});
	});
});
