import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { measure, moved, type Rects } from './encoders-window.ts';
import { describeWithIcecast, mountIsLive } from './icecast.ts';
import { storePassword, uniqueMount } from './stream.ts';
import { toneWav } from './tone-wav.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const STREAM_TIMEOUT_MS = 20_000;
const ANSWER_TIMEOUT_MS = 120_000;
const SONG_SECONDS = 120;
const SILENCE_DB = -60;
/** The tone is at about -9 dBFS: anything above this is the sound. */
const SOUND_DB = -30;
const MOUNT = uniqueMount('level');
const IDENTITY = { encoderId: 'main', secretRef: 'encoder:main' };

await describeWithIcecast('the level meter of the encoders window in the real app', (icecast) => {
	describe('with the sound of the deck', () => {
		let app: RunningApp;
		let song: string;

		const level = () =>
			app.ui.executeScript<number | null>(
				`const meter = document.querySelector('[role="meter"][aria-label="Input level"]');
				return meter ? Number(meter.getAttribute('aria-valuenow')) : null;`
			);

		const cardState = () =>
			app.ui.executeScript<string | null>(
				`return document.querySelector('li[data-encoder-id="main"]')?.dataset.state ?? null;`
			);

		/** The deck of the Deck window in the layout. */
		const callDeck = (command: string, args: object = {}) =>
			app.inspect.call('rpc', { command, args: { deckId: 'deck-a', ...args } });

		/** Plays the song, then pauses it: the meter follows both, and nothing in the window moves. */
		const playAndPause = async (baseline: Rects) => {
			await callDeck('deck_play');
			await waitUntil(
				'the meter to show the sound',
				async () => ((await level()) ?? SILENCE_DB) > SOUND_DB
			);
			assert.deepEqual(moved(baseline, await measure(app)), [], 'while the sound plays');

			await callDeck('deck_pause');
			await waitUntil('the meter to fall silent', async () => (await level()) === SILENCE_DB);
			assert.deepEqual(moved(baseline, await measure(app)), [], 'when the sound stops');
		};

		before(
			async () => {
				app = await startApp({
					environment: {
						STREAMLINE_AUDIO_BACKEND: 'null',
						DBUS_SESSION_BUS_ADDRESS: 'unix:path=/nonexistent'
					}
				});
				await waitUntil(
					'the shell',
					async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
					SHELL_TIMEOUT_MS
				);
				await app.inspect.call('rpc', {
					command: 'layout_save',
					args: {
						layout: {
							id: 'e2e',
							name: 'E2E',
							isActive: true,
							createdAt: 0,
							updatedAt: 0,
							instances: [
								{
									id: 'encoders-1',
									moduleId: 'streamline.encoders',
									title: 'Encoders',
									x: 20,
									y: 40,
									width: 560,
									height: 420,
									zIndex: 1,
									minimized: false,
									settingsJson: '{}'
								},
								{
									id: 'deck-a',
									moduleId: 'streamline.deck',
									title: 'A',
									x: 600,
									y: 40,
									width: 420,
									height: 208,
									zIndex: 2,
									minimized: false,
									settingsJson: '{}'
								}
							]
						}
					}
				});
				await app.inspect.call('rpc', {
					command: 'encoder_save',
					args: {
						encoder: {
							name: 'Main',
							encoderId: IDENTITY.encoderId,
							bitrateKbps: 128,
							sampleRate: 48_000,
							channels: 2,
							host: icecast.host,
							port: icecast.port,
							tls: false,
							mount: MOUNT,
							username: null,
							passwordRef: IDENTITY.secretRef,
							publicListing: false,
							streamName: null,
							description: null,
							genre: null,
							url: null
						}
					}
				});
				await storePassword(app.inspect, icecast.sourcePassword, IDENTITY);
				song = path.join(app.dataDir, 'tone.wav');
				await writeFile(song, toneWav(SONG_SECONDS));
				// The deck only loads a file that was dropped on the app.
				await app.inspect.call('drop_files', { paths: [song] });
				await callDeck('deck_load_file', { path: song, playNow: false });
				await app.ui.reload();
				// The meter is there before the encoders are listed.
				await waitUntil(
					'the meter and the encoder',
					async () => (await level()) !== null && (await cardState()) !== null,
					SHELL_TIMEOUT_MS
				);
			},
			{ timeout: 120_000 }
		);

		after(async () => {
			await app?.stop();
		});

		it('shows the sound that plays when every encoder is off, and silence when it stops', async () => {
			assert.equal(await cardState(), 'off');
			assert.equal(await level(), SILENCE_DB);

			await playAndPause(await measure(app));
		});

		it(
			'shows it just the same when an encoder is on',
			{ timeout: ANSWER_TIMEOUT_MS + 60_000 },
			async () => {
				const started = await app.ui.executeScript<boolean>(
					`const button = document.querySelector('li[data-encoder-id="main"] button[title="Start"]');
					button?.click();
					return Boolean(button);`
				);
				assert.ok(started);
				await waitUntil(
					'the encoder to go live',
					async () => (await cardState()) === 'live',
					ANSWER_TIMEOUT_MS
				);
				await waitUntil(
					'the mount on the server',
					() => mountIsLive(icecast, MOUNT),
					STREAM_TIMEOUT_MS
				);

				await playAndPause(await measure(app));

				await app.ui.executeScript(
					`document.querySelector('li[data-encoder-id="main"] button[title="Stop"]')?.click();`
				);
				await waitUntil('the encoder to stop', async () => (await cardState()) === 'stopped');
			}
		);
	});
});
