import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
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
import { assertOnlyLateBlocks, BLOCK_FRAMES, decodePart, measureTone } from './tone-breaks.ts';
import { SAMPLE_RATE, toneWav } from './tone-wav.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
/** Longer than the test takes: the tone may not end while the stream is heard. */
const TONE_SECONDS = 120;
/** How much of the stream is heard on each clock. */
const HEARD_SECONDS = 2;
/** The app looks for a lost output after 1, 2, 4 and 8 s, and opens it at the first look that finds it. */
const RETURN_TIMEOUT_MS = 20_000;
const QUIET_TIMEOUT_MS = 20_000;
/** From the smallest to the largest is the biggest change. The app starts with 256. */
const BUFFERS = [64, 1024, 256];
/** A CI runner made 10 in one run. Together they may not be a longer gap than a listener may wait. */
const MAX_LATE_BLOCKS = (MAX_GAP_MS / 1_000) * (SAMPLE_RATE / BLOCK_FRAMES);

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

/** A place in the stream, with how many late blocks are before it. */
interface Mark {
	byte: number;
	lateBlocks: number;
}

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
		/** One for each time the app had played on the device for a while. */
		const marks: Mark[] = [];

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

		const countLateBlocks = async () =>
			Number((await readStats(streamingRun.probe)).engine.lateBlocks);

		/**
		 * What the listener hears now, the engine rendered a moment ago. So the count of late blocks
		 * only fits a place in the stream when no block was late for longer than that moment.
		 */
		const markStream = async (): Promise<Mark> =>
			waitUntil(
				'a while without a late block',
				async () => {
					const lateBlocks = await countLateBlocks();
					await Promise.all([hearMore(), sleep(HEARD_SECONDS * 1_000)]);
					const byte = streamingRun.listener.bytes;
					return (await countLateBlocks()) === lateBlocks && { byte, lateBlocks };
				},
				QUIET_TIMEOUT_MS
			);

		/** Plays the tone on the output of the sound server, before the stream starts. */
		const playTone = async (app: RunningApp): Promise<void> => {
			// Nothing may play when this is another device: it could be one that someone hears.
			await waitUntil('the output of the sound server', async () => {
				const { engine } = await readStats(app.inspect);
				assert.deepEqual(engine.outputDevices, [`pipewire:${OUTPUT_NAME}`]);
				return true;
			});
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
		};

		const playsOnDevice = async (): Promise<void> => {
			await waitUntil(
				'the output to play',
				async () => (await outputStatus()) === 'open',
				RETURN_TIMEOUT_MS
			);
			await waitUntil('the device as the clock', async () => (await engineClock()) === 'device');
			await waitUntil('an empty status line', async () => (await statusLine()) === '');
			marks.push(await markStream());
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

		it('plays on when the device opens again with another buffer', async () => {
			const { app, probe } = streamingRun;
			for (const frames of BUFFERS) {
				const args = { key: 'audio.bufferFrames', value: frames };
				const answered = app.inspect.call('rpc', { command: 'settings_set', args });
				await waitUntil('the question that comes on air', async () =>
					app.ui.executeScript<boolean>(
						`const buttons = [...document.querySelectorAll('[data-modal] button')];
						const change = buttons.find((button) => button.textContent.trim() === 'Change');
						change?.click();
						return change !== undefined;`
					)
				);
				await answered;
				await waitUntil('the new buffer', async () => {
					const clock = await probe.call<unknown[]>('store_dump');
					return JSON.stringify(clock).includes(`"bufferFrames":${frames}`);
				});
				await playsOnDevice();
			}
		});

		it('gave the listener the tone all the while, without a gap or a jump', async (test) => {
			const { listener, probe } = streamingRun;
			assert.equal(marks.length, 3 + BUFFERS.length, 'the device did not play each time');
			const [first, last] = [marks[0], marks[marks.length - 1]];
			const { health } = await readStats(probe);
			const longestWaitMs = listener.takeLongestGapMs();
			const lateBlocks = last.lateBlocks - first.lateBlocks;
			const heardTone = measureTone(await decodePart(listener.heard, first.byte, last.byte));
			test.diagnostic(JSON.stringify({ ...heardTone, longestWaitMs, lateBlocks }));

			assert.equal(health.encoderDropoutsPcm, 0);
			assert.equal(health.encoderDropoutsNet, 0);
			assert.ok(longestWaitMs < MAX_GAP_MS, `the listener waited ${longestWaitMs} ms`);
			// Without real-time priority a few late blocks are expected, and each is silence in the stream.
			const allowedLateBlocks = Number(health.realtimeFallbacks) > 0 ? MAX_LATE_BLOCKS : 0;
			assert.ok(lateBlocks <= allowedLateBlocks, `${lateBlocks} blocks were late`);
			assertOnlyLateBlocks(heardTone, lateBlocks);
		});
	});
});
