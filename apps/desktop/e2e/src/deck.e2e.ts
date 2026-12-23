import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { rm, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { promisify } from 'node:util';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { silentWav } from './silent-wav.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const STATE_TIMEOUT_MS = 10_000;
const DRAG_TRIES = 3;
const DRAG_TIMEOUT_MS = 2_000;
const LONG_SONG_SECONDS = 60;
const DECK_INTERFACE = 'streamline:deck@1';
const SONG_SECONDS = 30;
const FADE_OUT_SECONDS = 3;
const SEEK_BAR = 'input[aria-label="Position in the song"]';
/** The values WebDriver gives these keys. */
const KEYS = {
	left: '\uE012',
	right: '\uE014',
	shift: '\uE008',
	control: '\uE009',
	alt: '\uE00A',
	releaseModifiers: '\uE000'
};
const KEY_SEEK_SECONDS = 5;
const KEY_SEEK_FINE_SECONDS = 1;
const KEY_SEEK_COARSE_SECONDS = 30;
const KEY_SEEK_SONG_SECONDS = 14;
/** Long enough for two seeks of 30 seconds and a third that stops at the end. */
const KEY_SEEK_LONG_SONG_SECONDS = 70;
/** How far from where a seek was asked the deck may be, in seconds, to be there. */
const SEEK_TOLERANCE = 0.15;
/** A seek of a playing deck lands a moment after the deck's position was read, so it can land a little short. */
const SEEK_PLAYING_SLACK = 0.5;
/** Shorter than the time the song needs to play 5 seconds on its own. */
const SEEK_PLAYING_TIMEOUT_MS = 2_000;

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

	const sliderTrack = async (label: string) => {
		const track = await app.ui.executeScript<{
			x: number;
			y: number;
			width: number;
			height: number;
		}>(
			`const slider = document.querySelector('input[aria-label="' + arguments[0] + '"]');
			const { x, y, width, height } = slider.getBoundingClientRect();
			return { x, y, width, height };`,
			label
		);
		return { ...track, middle: { x: track.x + track.width / 2, y: track.y + track.height / 2 } };
	};

	const volumeTrack = () => sliderTrack('Volume');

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

	/** Drags the position to the middle of the song, again when the real mouse pointer got in between. */
	const dragPositionToTheMiddle = async () => {
		for (let tries = 1; ; tries++) {
			const { x, middle } = await sliderTrack('Position in the song');
			await app.ui.drag({ x: x + 8, y: middle.y }, middle);
			try {
				return await waitUntil(
					'the song to go to its middle',
					async () => {
						const { position } = await deckState();
						return Math.abs(Number(position) - LONG_SONG_SECONDS / 2) < 5;
					},
					DRAG_TIMEOUT_MS
				);
			} catch (err) {
				if (tries === DRAG_TRIES) throw err;
			}
		}
	};

	it(
		'moves the playing song with the slider while the next song hangs in its load',
		{ skip: process.platform === 'win32' && 'a file that hangs is a named pipe here' },
		async () => {
			await loadFile(await dropSong('long.wav', LONG_SONG_SECONDS), true);
			await waitUntil('the long song to play', () => isPlayingSong('long'));
			// A library song, so only the deck reads its file: nothing but a write opens the pipe.
			const hung = await dropSong('hung.wav', 1);
			await app.inspect.call('rpc', {
				command: 'library_add',
				args: {
					request: {
						paths: [hung],
						folderId: 'all-media',
						beforeEntryId: null,
						keepSubfolders: false,
						asFolders: false,
						choices: []
					}
				}
			});
			await waitUntil('the song in the library', async () => {
				const songs = await app.inspect.call<{ total: number }>('rpc', {
					command: 'library_page',
					args: { folderId: 'all-media', text: 'hung', offset: 0 }
				});
				return songs.total === 1;
			});
			await rm(hung);
			await promisify(execFile)('mkfifo', [hung]);

			await loadFile(hung, true);
			await waitUntil('the load', async () => (await deckState()).isReady === false);
			await dragPositionToTheMiddle();

			await waitForText('deck-position', /^\s*0:[23]\d\.\d\s*$/);
			assert.equal((await deckState()).isReady, false, 'the load no longer hangs');
			assert.ok(await isPlayingSong('long'));

			await writeFile(hung, '');
			await waitUntil('the load to fail', async () => (await alertText()).includes('hung.wav'));
			assert.ok(await isPlayingSong('long'));
			assert.ok(Number((await deckState()).position) >= LONG_SONG_SECONDS / 2 - 5);
		}
	);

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

	describe('the arrow keys on the seek bar', () => {
		const position = async () => Number((await deckState()).position);

		/** Presses the key on the seek bar, and waits until the deck has gone to `expected`. */
		const pressAndWaitFor = async (key: string, expected: number) => {
			await app.ui.type(SEEK_BAR, key);
			await waitUntil(
				`the deck to be at ${expected} s`,
				async () => Math.abs((await position()) - expected) < SEEK_TOLERANCE
			);
		};

		before(async () => {
			await clickButton('Pause');
			await waitUntil('the deck to pause', async () => (await deckState()).isPlaying === false);
			await loadFile(await dropSong('seek-keys.wav', KEY_SEEK_SONG_SECONDS), false);
			await waitUntil('the song for the keys', async () => (await currentTitle()) === 'seek-keys');
			assert.equal(await position(), 0);
		});

		it('seeks 5 seconds on with ArrowRight and stops at the end of the song', async () => {
			await pressAndWaitFor(KEYS.right, KEY_SEEK_SECONDS);
			await waitForText('deck-position', /^0:05\.0$/);
			await pressAndWaitFor(KEYS.right, 2 * KEY_SEEK_SECONDS);
			await pressAndWaitFor(KEYS.right, KEY_SEEK_SONG_SECONDS);

			assert.equal((await deckState()).isPlaying, false);
			assert.equal(await currentTitle(), 'seek-keys');
		});

		it('seeks 5 seconds back with ArrowLeft and stops at the start of the song', async () => {
			await pressAndWaitFor(KEYS.left, KEY_SEEK_SONG_SECONDS - KEY_SEEK_SECONDS);
			await pressAndWaitFor(KEYS.left, KEY_SEEK_SONG_SECONDS - 2 * KEY_SEEK_SECONDS);
			await pressAndWaitFor(KEYS.left, 0);

			assert.equal((await deckState()).isPlaying, false);
		});

		it('keeps the role, the minimum, the maximum and the value of the slider', async () => {
			await pressAndWaitFor(KEYS.right, KEY_SEEK_SECONDS);

			const slider = await app.ui.executeScript<Record<string, string>>(
				`const bar = document.querySelector(arguments[0]);
				return { type: bar.type, min: bar.min, max: bar.max, value: bar.value };`,
				SEEK_BAR
			);
			assert.deepEqual(
				{ type: slider.type, min: slider.min, max: Number(slider.max) },
				{ type: 'range', min: '0', max: KEY_SEEK_SONG_SECONDS }
			);
			assert.ok(Math.abs(Number(slider.value) - KEY_SEEK_SECONDS) < SEEK_TOLERANCE);
		});

		it('keeps a playing deck playing after the seek', async () => {
			await pressAndWaitFor(KEYS.left, 0);
			await clickButton('Play');
			await waitUntil('the deck to play', async () => (await deckState()).isPlaying === true);

			const before = await position();

			await app.ui.type(SEEK_BAR, KEYS.right);

			await waitUntil(
				'the seek, which is faster than the song plays',
				async () => (await position()) >= before + KEY_SEEK_SECONDS - SEEK_PLAYING_SLACK,
				SEEK_PLAYING_TIMEOUT_MS
			);
			assert.equal((await deckState()).isPlaying, true);
			const seeked = await position();
			await waitUntil('the song to play on', async () => (await position()) > seeked);
			assert.equal(await currentTitle(), 'seek-keys');
			await clickButton('Pause');
		});

		describe('with Shift, Ctrl or Alt held', () => {
			/** The key pressed while the modifier is held down. */
			const chord = (modifier: string, key: string) => modifier + key + KEYS.releaseModifiers;

			before(async () => {
				await loadFile(await dropSong('seek-keys-long.wav', KEY_SEEK_LONG_SONG_SECONDS), false);
				await waitUntil(
					'the long song for the keys',
					async () => (await currentTitle()) === 'seek-keys-long'
				);
				assert.equal(await position(), 0);
			});

			it('seeks 1 second with Shift', async () => {
				await pressAndWaitFor(chord(KEYS.shift, KEYS.right), KEY_SEEK_FINE_SECONDS);
				await pressAndWaitFor(chord(KEYS.shift, KEYS.right), 2 * KEY_SEEK_FINE_SECONDS);
				await pressAndWaitFor(chord(KEYS.shift, KEYS.left), KEY_SEEK_FINE_SECONDS);
				await pressAndWaitFor(chord(KEYS.shift, KEYS.left), 0);
			});

			it('seeks 30 seconds with Ctrl and stops at the ends of the song', async () => {
				await pressAndWaitFor(chord(KEYS.control, KEYS.right), KEY_SEEK_COARSE_SECONDS);
				await pressAndWaitFor(chord(KEYS.control, KEYS.right), 2 * KEY_SEEK_COARSE_SECONDS);
				await pressAndWaitFor(chord(KEYS.control, KEYS.right), KEY_SEEK_LONG_SONG_SECONDS);
				const backOnce = KEY_SEEK_LONG_SONG_SECONDS - KEY_SEEK_COARSE_SECONDS;
				await pressAndWaitFor(chord(KEYS.control, KEYS.left), backOnce);
				await pressAndWaitFor(chord(KEYS.control, KEYS.left), backOnce - KEY_SEEK_COARSE_SECONDS);
				await pressAndWaitFor(chord(KEYS.control, KEYS.left), 0);
			});

			it('seeks 5 seconds with Alt', async () => {
				await pressAndWaitFor(chord(KEYS.alt, KEYS.right), KEY_SEEK_SECONDS);
				await pressAndWaitFor(chord(KEYS.alt, KEYS.left), 0);
			});
		});
	});
});
