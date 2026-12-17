import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const STATE_TIMEOUT_MS = 10_000;
const DECK_INTERFACE = 'streamline:deck@1';
const SAMPLE_RATE = 48_000;
const SONG_SECONDS = 30;
const FADE_OUT_SECONDS = 3;

/** A 16-bit stereo WAV of silence: the deck plays it, and nothing else about it matters. */
const silentWav = (seconds: number): Buffer => {
	const dataBytes = seconds * SAMPLE_RATE * 4;
	const header = Buffer.alloc(44);
	header.write('RIFF', 0);
	header.writeUInt32LE(36 + dataBytes, 4);
	header.write('WAVEfmt ', 8);
	header.writeUInt32LE(16, 16);
	header.writeUInt16LE(1, 20);
	header.writeUInt16LE(2, 22);
	header.writeUInt32LE(SAMPLE_RATE, 24);
	header.writeUInt32LE(SAMPLE_RATE * 4, 28);
	header.writeUInt16LE(4, 32);
	header.writeUInt16LE(16, 34);
	header.write('data', 36);
	header.writeUInt32LE(dataBytes, 40);
	return Buffer.concat([header, Buffer.alloc(dataBytes)]);
};

/** The text of a time display, such as `-0:02.6`, in seconds. */
const seconds = (display: string): number => {
	const [, minutes, wholeSeconds, tenths] = /(\d+):(\d+)\.(\d)/.exec(display) ?? [];
	return Number(minutes) * 60 + Number(wholeSeconds) + Number(tenths) / 10;
};

describe('the deck in the app', () => {
	let app: RunningApp;

	const deckState = async (): Promise<Record<string, unknown>> => {
		const entries = await app.inspect.call<unknown>('store_dump');
		const entry = Array.isArray(entries)
			? entries.find(
					(candidate) =>
						isRecord(candidate) &&
						candidate.instance === 'deck' &&
						candidate.interface === DECK_INTERFACE
				)
			: undefined;
		return isRecord(entry) && isRecord(entry.state) ? entry.state : {};
	};

	/** Writes a silent song the way a drop on the window hands it over, and returns its path. */
	const dropSong = async (name: string, songSeconds: number): Promise<string> => {
		const song = path.join(app.dataDir, name);
		await writeFile(song, silentWav(songSeconds));
		await app.inspect.call('drop_files', { paths: [song] });
		return song;
	};

	/** `playNow` is what a drop with Shift held asks for. */
	const loadFile = (song: string, playNow: boolean) =>
		app.inspect.call('rpc', { command: 'deck_load_file', args: { path: song, playNow } });

	const currentTitle = async () => {
		const { currentSong } = await deckState();
		return isRecord(currentSong) ? currentSong.title : null;
	};

	const isPlayingSong = async (title: string) =>
		(await deckState()).isPlaying === true && (await currentTitle()) === title;

	const alertText = () =>
		app.ui.executeScript<string>(
			`return document.querySelector('[role="alert"]')?.textContent ?? ''`
		);

	const text = (testId: string) =>
		app.ui.executeScript<string>(
			`return document.querySelector('[data-testid="${testId}"]')?.textContent ?? ''`
		);

	/** The deck window follows the store a moment later. */
	const waitForText = (testId: string, expected: RegExp) =>
		waitUntil(`${testId} to show ${expected}`, async () => expected.test(await text(testId)));

	const clickButton = async (title: string) => {
		const button = `button[title="${title}"]:enabled`;
		await waitUntil(`the ${title} button`, () =>
			app.ui.executeScript<boolean>('return document.querySelector(arguments[0]) !== null', button)
		);
		await app.ui.click(button);
	};

	before(
		async () => {
			app = await startApp({ environment: { STREAMLINE_AUDIO_BACKEND: 'null' } });
			await waitUntil(
				'the heading',
				async () => (await app.ui.text('h1')) === 'Streamline',
				SHELL_TIMEOUT_MS
			);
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
							{
								id: 'deck-a',
								moduleId: 'deck',
								title: 'Deck',
								x: 40,
								y: 40,
								width: 420,
								height: 200,
								zIndex: 1,
								minimized: false,
								settingsJson: '{}'
							}
						]
					}
				}
			});
			await app.ui.executeScript('location.reload(); return null;');
			await waitUntil(
				'the deck window',
				async () => (await text('deck-duration')) !== '',
				SHELL_TIMEOUT_MS
			);
			await loadFile(await dropSong('thirty-seconds.wav', SONG_SECONDS), false);
			await waitUntil('the song in the deck', async () => (await deckState()).isReady === true);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
	});

	const volumeTrack = async () => {
		const track = await app.ui.executeScript<{
			x: number;
			y: number;
			width: number;
			height: number;
		}>(
			`const { x, y, width, height } = document.querySelector('input[aria-label="Volume"]').getBoundingClientRect();
			return { x, y, width, height };`
		);
		return { ...track, middle: { x: track.x + track.width / 2, y: track.y + track.height / 2 } };
	};

	/**
	 * Drags the fader to about -10 dB. When another window opens or closes, the app can get an event
	 * of the real mouse pointer, which takes the slider along in the middle of the drag. So this drags
	 * again until the volume is right.
	 */
	const dragVolumeDown = () =>
		waitUntil(
			'the volume to be about -10 dB',
			async () => {
				const track = await volumeTrack();
				await app.ui.drag({ x: track.middle.x, y: track.y + 8 }, track.middle);
				const decibels = 20 * Math.log10(Number((await deckState()).volume));
				assert.ok(decibels > -16 && decibels < -4, `the volume is ${decibels} dB`);
				return true;
			},
			STATE_TIMEOUT_MS
		);

	it('sets the volume when the volume slider is dragged with the mouse, in dB', async () => {
		await dragVolumeDown();

		await waitForText('deck-volume', /^\s*-\d+\.\d dB\s*$/);
	});

	it('goes back to 0 dB with the reset button', async () => {
		await clickButton('Reset volume to 0 dB');

		await waitUntil('the volume to be 0 dB', async () => (await deckState()).volume === 1);
		await waitForText('deck-volume', /^\s*0\.0 dB\s*$/);
	});

	it('goes back to 0 dB with a double-click on the fader', async () => {
		await dragVolumeDown();

		await app.ui.doubleClick((await volumeTrack()).middle);

		await waitUntil('the volume to be 0 dB', async () => (await deckState()).volume === 1);
		await waitForText('deck-volume', /^\s*0\.0 dB\s*$/);
	});

	it('counts the remaining time down to the end of the fade while it fades out', async () => {
		await clickButton('Play');
		await waitUntil('the deck to play', async () => (await deckState()).isPlaying === true);
		assert.ok(seconds(await text('deck-remaining')) > SONG_SECONDS - 5);

		await clickButton('Fade out');

		const remaining = await waitUntil(
			'the remaining time to show the fade',
			async () => {
				const shown = seconds(await text('deck-remaining'));
				return shown <= FADE_OUT_SECONDS ? shown : false;
			},
			STATE_TIMEOUT_MS
		);
		assert.ok(remaining > 0, 'the remaining time is already at the end of the fade');
		await waitUntil('the deck to empty', async () => (await deckState()).currentSong === null);
		await waitForText('deck-remaining', /^-0:00\.0$/);
	});

	it('refuses a load onto a playing deck, and replaces the song when asked to', async () => {
		await loadFile(await dropSong('first.wav', SONG_SECONDS), false);
		await waitUntil('the first song', async () => (await currentTitle()) === 'first');
		await clickButton('Play');
		await waitUntil('the deck to play', async () => (await deckState()).isPlaying === true);
		const second = await dropSong('second.wav', SONG_SECONDS);

		await assert.rejects(loadFile(second, false), /playing/);
		assert.equal(await currentTitle(), 'first');

		await loadFile(second, true);

		await waitUntil('the second song', async () => (await currentTitle()) === 'second');
		await waitUntil('the second song to play', async () => {
			const { isPlaying, position } = await deckState();
			return isPlaying === true && typeof position === 'number' && position > 0;
		});
	});

	it('shows the time left in a song that replaces a fading one, not that of the fade', async () => {
		await clickButton('Fade out');
		await waitUntil(
			'the remaining time to show the fade',
			async () => seconds(await text('deck-remaining')) <= FADE_OUT_SECONDS
		);

		await loadFile(await dropSong('replacement.wav', SONG_SECONDS), true);

		await waitUntil(
			'the remaining time of the new song',
			async () => seconds(await text('deck-remaining')) > SONG_SECONDS - 5,
			2_000
		);
		assert.ok(await isPlayingSong('replacement'));
	});

	it('keeps the playing song when the song that should replace it fails to load', async () => {
		const empty = path.join(app.dataDir, 'empty.mp3');
		await writeFile(empty, '');
		await app.inspect.call('drop_files', { paths: [empty] });

		await loadFile(empty, true);

		await waitUntil(
			'the failure in the deck',
			async () => (await alertText()).includes('empty.mp3'),
			STATE_TIMEOUT_MS
		);
		assert.equal(await currentTitle(), 'replacement');
		const before = (await deckState()).position;
		assert.equal((await deckState()).isPlaying, true);
		await waitUntil('the song to play on', async () => {
			const { position } = await deckState();
			return typeof before === 'number' && typeof position === 'number' && position > before;
		});
	});

	it('plays a song loaded to play now onto a paused deck at once', async () => {
		await clickButton('Pause');
		await waitUntil('the deck to pause', async () => (await deckState()).isPlaying === false);

		await loadFile(await dropSong('third.wav', SONG_SECONDS), true);

		await waitUntil('the third song to play', () => isPlayingSong('third'));
	});

	it('plays a song loaded to play now onto an empty deck at once', async () => {
		await clickButton('Fade out');
		await waitUntil(
			'the deck to empty',
			async () => (await deckState()).currentSong === null,
			STATE_TIMEOUT_MS
		);

		await loadFile(await dropSong('fourth.wav', SONG_SECONDS), true);

		await waitUntil('the fourth song to play', () => isPlayingSong('fourth'));
	});
});
