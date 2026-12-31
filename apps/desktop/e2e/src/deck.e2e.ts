import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { constants } from 'node:fs';
import { mkdir, open, rm, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { promisify } from 'node:util';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { silentWav, writeLongWav } from './silent-wav.ts';
import { toastsAreInPlace } from './toasts.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const STATE_TIMEOUT_MS = 10_000;
const DRAG_TRIES = 3;
const DRAG_TIMEOUT_MS = 2_000;
const LONG_SONG_SECONDS = 60;
/** Half of it is over 100 minutes too, so all three times are at their longest there. */
const HOURS_LONG_SONG_SECONDS = 5 * 60 * 60;
const DECK_INTERFACE = 'streamline:deck@1';
const SONG_SECONDS = 30;
const FADE_OUT_SECONDS = 3;
const SEEK_BAR = 'input[aria-label="Position in the song"]';
const DECK_TITLE_BAR = '[data-window-id="deck-a"] [data-drag-handle]';
/** The values WebDriver gives these keys. */
const KEYS = {
	left: '\uE012',
	right: '\uE014',
	shift: '\uE008',
	control: '\uE009',
	alt: '\uE00A',
	enter: '\uE007',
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
						candidate.instance === 'deck-a' &&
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
		app.inspect.call('rpc', {
			command: 'deck_load_file',
			args: { deckId: 'deck-a', path: song, playNow }
		});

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
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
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
								moduleId: 'streamline.deck',
								title: 'A',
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
			await app.ui.reload();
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

	it('goes back to the start of the song with Stop, and plays it again from there', async () => {
		await loadFile(await dropSong('stopped.wav', LONG_SONG_SECONDS), false);
		await waitUntil('the song', async () => (await currentTitle()) === 'stopped');
		await clickButton('Play');
		await waitUntil('the deck to play', async () => (await deckState()).isPlaying === true);
		await dragPositionToTheMiddle();

		await clickButton('Stop');

		await waitUntil('the deck to stop', async () => (await deckState()).isPlaying === false);
		await waitForText('deck-position', /^\s*0:00\.0\s*$/);
		await waitForText('deck-remaining', /^-1:00\.0$/);
		assert.equal(await currentTitle(), 'stopped');

		await clickButton('Play');
		await waitUntil('the deck to play', async () => Number((await deckState()).position) > 0);
		assert.ok(Number((await deckState()).position) < 5, 'it plays from the start');
	});

	it('empties the playing deck with Eject from the keyboard, and has nothing left to press', async () => {
		assert.ok(await isPlayingSong('stopped'));
		await app.ui.executeScript(
			`document.querySelector('button[title="Eject"]').focus(); return null;`
		);

		await app.ui.press(KEYS.enter);

		await waitUntil('the empty deck', async () => (await currentTitle()) === null);
		assert.equal((await deckState()).isPlaying, false);
		await waitForText('deck-position', /^\s*0:00\.0\s*$/);
		const enabled = await app.ui.executeScript<string[]>(
			`return [...document.querySelectorAll('[data-deck-window] button:enabled')].map(({ title }) => title);`
		);
		assert.deepEqual(enabled, ['Reset volume to 0 dB']);
		assert.equal(
			await app.ui.executeScript<boolean>(
				`return document.activeElement.closest('[data-deck-window]') !== null;`
			),
			true,
			'the deck keeps the focus'
		);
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

		const waitForPosition = (expected: number) =>
			waitUntil(
				`the deck to be at ${expected} s`,
				async () => Math.abs((await position()) - expected) < SEEK_TOLERANCE
			);

		/** Presses the key on the seek bar, and waits until the deck has gone to `expected`. */
		const pressAndWaitFor = async (key: string, expected: number) => {
			await app.ui.type(SEEK_BAR, key);
			await waitForPosition(expected);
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

		it('seeks with the arrow keys after a click on the title bar of the deck', async () => {
			const before = await position();

			await app.ui.click(DECK_TITLE_BAR);
			assert.equal(
				await app.ui.executeScript<boolean>(
					'return document.activeElement === document.querySelector(arguments[0])',
					SEEK_BAR
				),
				false,
				'the seek bar no longer has the focus'
			);
			await app.ui.press(KEYS.right);
			await waitForPosition(before + KEY_SEEK_SECONDS);
			await app.ui.press(KEYS.left);
			await waitForPosition(before);
		});

		it('loses its border and its keys after a click on the background, and nothing moves', async () => {
			/** The border of the deck window, and the place of it and of everything in it. */
			const deckWindow = () =>
				app.ui.executeScript<{ border: string; places: string[] }>(
					`const section = document.querySelector('[data-window-id="deck-a"]');
					const place = (element) => {
						const { x, y, width, height } = element.getBoundingClientRect();
						return [x, y, width, height].join(',');
					};
					return {
						border: getComputedStyle(section).borderTopColor,
						places: [section, ...section.querySelectorAll('*')].map(place)
					};`
				);
			const background = await app.ui.executeScript<{ x: number; y: number; isWindow: boolean }>(
				`const { right, bottom } = document.querySelector('main').getBoundingClientRect();
				const x = right - 20;
				const y = bottom - 20;
				return { x, y, isWindow: document.elementFromPoint(x, y)?.closest('[data-window-id]') != null };`
			);
			assert.equal(background.isWindow, false, 'the point is on the background');

			await app.ui.click(DECK_TITLE_BAR);
			const inFocus = await deckWindow();
			await app.ui.clickAt(background);
			await waitUntil(
				'the border of a window out of focus',
				async () => (await deckWindow()).border !== inFocus.border
			);

			const before = await position();
			await app.ui.press(KEYS.right);
			await new Promise((resolve) => setTimeout(resolve, SEEK_PLAYING_TIMEOUT_MS / 4));
			assert.equal(await position(), before, 'Right did not seek');
			assert.deepEqual((await deckWindow()).places, inFocus.places);

			await app.ui.click(DECK_TITLE_BAR);
			assert.equal((await deckWindow()).border, inFocus.border);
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

describe('the messages in the deck window', () => {
	let app: RunningApp;
	let steady: string;
	let other: string;
	let empty: string;
	/** More files that fail to load, as a message that says the same as an open one is not shown twice. */
	let emptyTwo: string;
	let emptyThree: string;

	type Place = { x: number; y: number; width: number; height: number };
	const TOAST = '[data-module-toasts] [role="alert"]';
	const REFUSED = /The deck is playing, so it won't load another song/;

	const deckState = async (): Promise<Record<string, unknown>> => {
		const entries = await app.inspect.call<unknown>('store_dump');
		const entry = Array.isArray(entries)
			? entries.find(
					(candidate) =>
						isRecord(candidate) &&
						candidate.instance === 'deck-a' &&
						candidate.interface === DECK_INTERFACE
				)
			: undefined;
		return isRecord(entry) && isRecord(entry.state) ? entry.state : {};
	};

	const currentTitle = async () => {
		const { currentSong } = await deckState();
		return isRecord(currentSong) ? currentSong.title : null;
	};

	const loadFile = (song: string, playNow: boolean) =>
		app.inspect.call('rpc', {
			command: 'deck_load_file',
			args: { deckId: 'deck-a', path: song, playNow }
		});

	/** A drop of `song` the deck window hears of, at `at` in the page. */
	const dropAt = (song: string, at: { x: number; y: number }, shift = false) =>
		app.inspect.call('drop_files', { paths: [song], at: { ...at, shift } });

	const toastText = () =>
		app.ui.executeScript<string>(
			'return document.querySelector(arguments[0])?.textContent ?? ""',
			TOAST
		);

	/** How many messages show while none comes in, moves or leaves, and nothing while one does. */
	const toastsAtRest = () =>
		app.ui.executeScript<number | null>(
			`const toasts = [...document.querySelectorAll('[data-module-toasts] [data-toast-id]')];
			if (toasts.some((toast) => toast.getAnimations().length > 0)) return null;
			return toasts.filter((toast) => getComputedStyle(toast).visibility === 'visible').length;`
		);

	/**
	 * Waits until the message shows, and has slid in all the way, so its buttons are in the window. It
	 * takes one look at all of it: between two looks a next message can come in on top.
	 */
	const waitForToast = (expected: RegExp) =>
		waitUntil(`the message ${expected}`, async () => {
			const textInPlace = await app.ui.executeScript<string | null>(
				`const toast = document.querySelector(arguments[0]);
				if (!toast) return null;
				const layer = toast.closest('[data-module-toasts]');
				if (toast.getBoundingClientRect().x !== layer.getBoundingClientRect().x) return null;
				const isMoving = (other) => other.getAnimations().length > 0;
				if ([...layer.querySelectorAll('[data-toast-id]')].some(isMoving)) return null;
				return toast.textContent;`,
				TOAST
			);
			return textInPlace !== null && expected.test(textInPlace);
		});

	const waitForNoToast = () =>
		waitUntil('no message', async () => (await toastText()) === '', STATE_TIMEOUT_MS);

	/** The "+1" under the messages, for those that have no room to show yet. */
	const waitingCount = () =>
		app.ui.executeScript<string>(
			`return document.querySelector('[data-module-toasts] [role="presentation"] > span > [aria-hidden="true"]')?.textContent ?? '';`
		);

	const shownToasts = () =>
		app.ui.executeScript<number>('return document.querySelectorAll(arguments[0]).length', TOAST);

	const place = (selector: string) =>
		app.ui.executeScript<Place>(
			`const { x, y, width, height } = document.querySelector(arguments[0]).getBoundingClientRect();
			return { x, y, width, height };`,
			selector
		);

	const middleOf = async (selector: string) => {
		const { x, y, width, height } = await place(selector);
		return { x: x + width / 2, y: y + height / 2 };
	};

	/**
	 * Drops the broken files at `at`, each once the message of the one before is in its place: a drop
	 * cancels the load of a file the deck still reads, and a cancelled load gives no message. Under
	 * the pointer a new message would wait, so the pointer goes off the messages first.
	 */
	const dropBroken = async (files: string[], at: { x: number; y: number }) => {
		await app.ui.movePointer(await middleOf('input[aria-label="Volume"]'));
		for (const file of files) {
			await dropAt(file, at);
			await waitForToast(new RegExp(path.basename(file)));
		}
	};

	/** Where the title and every control of the deck are, and how big. */
	const deckPlaces = () =>
		app.ui.executeScript<Record<string, Place>>(
			`const deck = document.querySelector('[data-deck-window]');
			const place = (selector) => {
				const { x, y, width, height } = deck.querySelector(selector).getBoundingClientRect();
				return { x, y, width, height };
			};
			return {
				title: place('[data-testid="deck-title"]'),
				artist: place('[data-testid="deck-artist"]'),
				loadingLine: place('[data-testid="deck-loading-next"]'),
				position: place('[data-testid="deck-position"]'),
				duration: place('[data-testid="deck-duration"]'),
				remaining: place('[data-testid="deck-remaining"]'),
				play: place('button[title="Play"], button[title="Pause"]'),
				stop: place('button[title="Stop"]'),
				eject: place('button[title="Eject"]'),
				fadeOut: place('button[title="Fade out"]'),
				slider: place('input[aria-label="Position in the song"]'),
				volume: place('input[aria-label="Volume"]'),
				meter: place('[data-channel="0"]')
			};`
		);

	const clickButton = async (title: string) => {
		const button = `button[title="${title}"]:enabled`;
		await waitUntil(`the ${title} button`, () =>
			app.ui.executeScript<boolean>('return document.querySelector(arguments[0]) !== null', button)
		);
		await app.ui.click(button);
	};

	const play = async () => {
		await clickButton('Play');
		await waitUntil('the deck to play', async () => (await deckState()).isPlaying === true);
	};

	const pause = async () => {
		await clickButton('Pause');
		await waitUntil('the deck to pause', async () => (await deckState()).isPlaying === false);
	};

	/** Shows the deck in a window of `width` x `height`, title bar included, with a paused song. */
	const showDeck = async (width: number, height: number) => {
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
							moduleId: 'streamline.deck',
							title: 'A',
							x: 40,
							y: 40,
							width,
							height,
							zIndex: 1,
							minimized: false,
							settingsJson: '{}'
						}
					]
				}
			}
		});
		await app.ui.executeScript('window.beforeReload = true; location.reload(); return null;');
		await waitUntil(
			'the deck window',
			() =>
				app.ui.executeScript<boolean>(
					`return window.beforeReload === undefined &&
						document.querySelector('[data-testid="deck-duration"]') !== null`
				),
			SHELL_TIMEOUT_MS
		);
		if ((await deckState()).isPlaying === true) await pause();
		await app.inspect.call('drop_files', { paths: [steady] });
		await loadFile(steady, false);
		await waitUntil('the steady song', async () => {
			const { isReady } = await deckState();
			return isReady === true && (await currentTitle()) === 'steady';
		});
	};

	const LOADING_LINE = '[data-testid="deck-loading-next"]';
	const ARTIST_LINE = '[data-testid="deck-artist"]';
	const isWindows = process.platform === 'win32' && 'a file that hangs is a named pipe here';

	/** A dropped file whose load hangs: a named pipe that nothing writes to. */
	const hangingFile = async () => {
		const hung = path.join(app.dataDir, 'hung.wav');
		await rm(hung, { force: true });
		await promisify(execFile)('mkfifo', [hung]);
		await app.inspect.call('drop_files', { paths: [hung] });
		return hung;
	};

	/**
	 * Opens the pipe for writing until the load is over. Each open lets the read that waits for one
	 * go on, to the end of the empty pipe: first that of the tags, then that of the audio.
	 */
	const endTheHang = (hung: string) =>
		waitUntil('the load to end', async () => {
			// Fails while nothing reads the pipe.
			await open(hung, constants.O_WRONLY | constants.O_NONBLOCK).then(
				(writer) => writer.close(),
				() => {}
			);
			return (await deckState()).loadingFile === null;
		});

	/** WebDriver reads the text of an element in a deck window as empty, so it is read here. */
	const textOf = (selector: string) =>
		app.ui.executeScript<string>(
			'return document.querySelector(arguments[0]).textContent.trim()',
			selector
		);

	/** Whether the element shows all of its text. */
	const isWhole = (selector: string) =>
		app.ui.executeScript<boolean>(
			`const { scrollWidth, clientWidth, scrollHeight, clientHeight } = document.querySelector(arguments[0]);
			return clientHeight > 0 && scrollWidth <= clientWidth && scrollHeight <= clientHeight;`,
			selector
		);

	/** Whether the spinner turns in the line, within the height the line has. */
	const spinsWithin = (selector: string) =>
		app.ui.executeScript<boolean>(
			`const line = document.querySelector(arguments[0]);
			const spinner = line.querySelector('[data-testid="deck-spinner"]');
			if (spinner === null) return false;
			const outer = line.getBoundingClientRect();
			const inner = spinner.getBoundingClientRect();
			return inner.height > 0 && inner.top >= outer.top && inner.bottom <= outer.bottom;`,
			selector
		);

	/** Whether the element is in sight: nothing covers its middle, and no scroll hides it. */
	const isInSight = (selector: string) =>
		app.ui.executeScript<boolean>(
			`const element = document.querySelector(arguments[0]);
			const { x, y, width, height } = element.getBoundingClientRect();
			return element.contains(document.elementFromPoint(x + width / 2, y + height / 2));`,
			selector
		);

	/** Whether all that the deck has fits in it, so nothing scrolls. */
	const fitsInTheDeck = () =>
		app.ui.executeScript<boolean>(
			`const elements = [...document.querySelectorAll('[data-deck-window] *')];
			return elements.every((element) =>
				getComputedStyle(element).overflowY !== 'auto' || element.scrollHeight <= element.clientHeight);`
		);

	const TIMES = ['deck-position', 'deck-duration', 'deck-remaining'];

	const times = async () =>
		(await Promise.all(TIMES.map((testId) => textOf(`[data-testid="${testId}"]`)))).join(' ');

	/** The letters the times are in, once for all that have the same ones. */
	const lettersOfTheTimes = () =>
		app.ui.executeScript<string[]>(
			`const letters = arguments[0].map((testId) => {
				const { fontFamily, fontSize } = getComputedStyle(document.querySelector('[data-testid="' + testId + '"]'));
				return fontSize + ' ' + fontFamily;
			});
			return [...new Set(letters)];`,
			TIMES
		);

	/** Whether there is room between the three times, and between them and the edges of their panel. */
	const areTimesApart = () =>
		app.ui.executeScript<boolean>(
			`const times = arguments[0].map((testId) => document.querySelector('[data-testid="' + testId + '"]'));
			const panel = times[0].parentElement.parentElement.getBoundingClientRect();
			const texts = times.map((time) => {
				const range = document.createRange();
				range.selectNodeContents(time);
				return range.getBoundingClientRect();
			});
			const edges = [panel.left, ...texts.flatMap(({ left, right }) => [left, right]), panel.right];
			return edges.every((edge, i) => i % 2 === 0 || edges[i] - edges[i - 1] >= 1);`,
			TIMES
		);

	const dismissTheMessage = async () => {
		await toastsAreInPlace(app.ui);
		await app.ui.click(`${TOAST} button[aria-label="Dismiss"]`);
		await waitForNoToast();
	};

	/** The refusal of a drop on the playing deck: the longest message the deck has. */
	const refuseADrop = async () => {
		await play();
		await dropAt(other, await middleOf('[data-testid="deck-duration"]'));
		await waitForToast(REFUSED);
	};

	before(
		async () => {
			app = await startApp({ environment: { STREAMLINE_AUDIO_BACKEND: 'null' } });
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			steady = path.join(app.dataDir, 'steady.wav');
			other = path.join(app.dataDir, 'other.wav');
			empty = path.join(app.dataDir, 'empty.mp3');
			emptyTwo = path.join(app.dataDir, 'empty-two.mp3');
			emptyThree = path.join(app.dataDir, 'empty-three.mp3');
			await writeFile(steady, silentWav(LONG_SONG_SECONDS));
			await writeFile(other, silentWav(LONG_SONG_SECONDS));
			for (const file of [empty, emptyTwo, emptyThree]) await writeFile(file, '');
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
	});

	const SIZES = [
		[480, 208],
		[240, 224],
		[200, 150]
	];

	for (const [width, height] of SIZES) {
		it(`has every control in sight, and moves none with Stop and Eject, at ${width}x${height}`, async () => {
			await showDeck(width, height);
			const before = await deckPlaces();
			const slider = 'input[aria-label="Position in the song"]';
			for (const title of ['Play', 'Stop', 'Eject', 'Fade out']) {
				assert.ok(await isInSight(`button[title="${title}"]`), title);
			}
			assert.ok(await isInSight(slider), 'the slider');
			assert.ok((await place(slider)).width >= 48, 'the slider is wide enough to drag');
			assert.ok(await fitsInTheDeck(), 'nothing scrolls');

			await play();
			assert.deepEqual(await deckPlaces(), before, 'while it plays');
			await clickButton('Stop');
			await waitUntil('the deck to stop', async () => (await deckState()).isPlaying === false);
			assert.deepEqual(await deckPlaces(), before, 'after Stop');
			await clickButton('Eject');
			await waitUntil('the empty deck', async () => (await currentTitle()) === null);
			await waitUntil('the empty window', async () =>
				(await textOf('[data-testid="deck-title"]')).includes('Drop a song here')
			);
			assert.deepEqual(await deckPlaces(), before, 'after Eject');
			// The pointer is still on Eject, which is off now.
			await waitUntil('the colours of a button that is off', () =>
				app.ui.executeScript<boolean>(
					`const [eject, stop] = ['Eject', 'Stop'].map((title) =>
						getComputedStyle(document.querySelector('button[title="' + title + '"]')));
					return ['color', 'backgroundColor', 'borderColor'].every((name) => eject[name] === stop[name]);`
				)
			);
		});
	}

	for (const [width, height] of SIZES) {
		it(`moves nothing when a mix of 5 hours comes into an empty deck, at ${width}x${height}`, async () => {
			await showDeck(width, height);
			await clickButton('Eject');
			await waitUntil('the empty deck', async () => (await currentTitle()) === null);
			await app.ui.reload();
			await waitUntil('the deck window', () =>
				app.ui.executeScript<boolean>(
					`return document.querySelector('[data-testid="deck-duration"]') !== null`
				)
			);
			const before = await deckPlaces();
			const letters = await lettersOfTheTimes();
			assert.equal(letters.length, 1);
			// Only a wide deck has room for these.
			assert.equal(letters[0].includes('monospace'), width === 480, letters[0]);
			const mix = path.join(app.dataDir, 'mix.wav');
			await writeLongWav(mix, HOURS_LONG_SONG_SECONDS);

			await app.inspect.call('drop_files', { paths: [mix] });
			await loadFile(mix, false);
			await waitUntil('the mix', async () => (await currentTitle()) === 'mix');
			await app.inspect.call('rpc', {
				command: 'deck_seek',
				args: { deckId: 'deck-a', seconds: HOURS_LONG_SONG_SECONDS / 2 }
			});
			await waitUntil('the middle of the mix', async () => (await times()).startsWith('150:00.0'));

			assert.equal(await times(), '150:00.0 300:00.0 -150:00.0');
			assert.deepEqual(await lettersOfTheTimes(), letters);
			assert.deepEqual(await deckPlaces(), before);
			assert.ok(await fitsInTheDeck(), 'nothing scrolls');
			assert.ok(await areTimesApart(), 'the times are in their panel, and not in each other');
		});

		it(`fits in the deck again after it had to scroll, at ${width}x${height}`, async () => {
			await showDeck(width, height);
			const before = await deckPlaces();
			const setHeight = (value: string) =>
				app.ui.executeScript(
					`document.querySelector('[data-deck-window]').style.height = arguments[0]; return null;`,
					value
				);

			await setHeight('3rem');
			await waitUntil('the deck to scroll', async () => !(await fitsInTheDeck()));
			await setHeight('');

			await waitUntil('the deck to fit', fitsInTheDeck, DRAG_TIMEOUT_MS);
			assert.deepEqual(await deckPlaces(), before);
		});
	}

	for (const [width, height] of SIZES) {
		it(`moves no control of the deck when a failed load or a refusal comes and goes, at ${width}x${height}`, async () => {
			await showDeck(width, height);
			const before = await deckPlaces();

			await app.inspect.call('drop_files', { paths: [empty] });
			await loadFile(empty, false);
			await waitForToast(/empty\.mp3/);
			assert.deepEqual(await deckPlaces(), before, 'while the failed load shows');
			await dismissTheMessage();
			assert.deepEqual(await deckPlaces(), before, 'after the failed load');

			await refuseADrop();
			assert.deepEqual(await deckPlaces(), before, 'while the refusal shows');
			const timesTop = await app.ui.executeScript<number>(
				`return document.querySelector('[data-testid="deck-position"]').parentElement.parentElement.getBoundingClientRect().y;`
			);
			const toast = await place(TOAST);
			assert.ok(toast.y + toast.height <= timesTop, 'the message covers the times');
			await dropAt(other, await middleOf('[data-testid="deck-duration"]'), true);
			await waitForNoToast();
			await waitUntil('the other song', async () => (await currentTitle()) === 'other');
			assert.deepEqual(await deckPlaces(), before, 'after the refusal');
			await pause();
		});
	}

	for (const [width, height] of SIZES) {
		it(
			`says on a line of its own that the next file loads, and moves no control, at ${width}x${height}`,
			{ skip: isWindows },
			async () => {
				await showDeck(width, height);
				const before = await deckPlaces();
				const hung = await hangingFile();

				await loadFile(hung, false);
				// The smallest deck has no room for one more line, so it says it in place of the artist.
				const line = width > 200 ? LOADING_LINE : ARTIST_LINE;
				await waitUntil('the line', async () => (await textOf(line)) === 'Loading next: hung.wav');
				assert.ok(await isInSight(line), 'the line is in sight');
				assert.ok(await isWhole(line), 'the line is not cut off');
				assert.ok(await spinsWithin(line), 'the spinner turns within the line');
				assert.equal(await currentTitle(), 'steady');
				assert.deepEqual(await deckPlaces(), before, 'while the next file loads');

				await endTheHang(hung);
				await waitForToast(/hung\.wav/);
				assert.equal(await textOf(line), '');
				assert.deepEqual(await deckPlaces(), before, 'after the load failed');
				await dismissTheMessage();
			}
		);
	}

	it(
		'says on an empty deck which file it loads where the title comes, and moves nothing',
		{ skip: isWindows },
		async () => {
			await showDeck(480, 208);
			await play();
			await clickButton('Fade out');
			await waitUntil('the empty deck', async () => (await currentTitle()) === null);
			const before = await deckPlaces();
			const hung = await hangingFile();

			await loadFile(hung, false);
			const title = '[data-testid="deck-title"]';
			await waitUntil('the title', async () => (await textOf(title)) === 'Loading hung.wav');
			assert.ok(await spinsWithin(title), 'the spinner turns within the title');
			assert.deepEqual(await deckPlaces(), before, 'while the file loads');

			await endTheHang(hung);
			await waitForToast(/hung\.wav/);
			assert.equal(await textOf(title), 'Drop a song here');
			assert.deepEqual(await deckPlaces(), before, 'after the load failed');
			await dismissTheMessage();
		}
	);

	it(
		'cancels a first load that hangs with Eject, and moves nothing',
		{ skip: isWindows },
		async () => {
			await showDeck(200, 150);
			await clickButton('Eject');
			await waitUntil('the empty deck', async () => (await currentTitle()) === null);
			const before = await deckPlaces();
			const hung = await hangingFile();
			await loadFile(hung, false);
			const title = '[data-testid="deck-title"]';
			await waitUntil('the title', async () => (await textOf(title)) === 'Loading hung.wav');
			assert.ok(await isInSight(title), 'the title is in sight');
			assert.deepEqual(await deckPlaces(), before, 'while the file loads');

			await clickButton('Eject');

			await waitUntil('the empty deck', async () => (await deckState()).loadingFile === null);
			await waitUntil('the title', async () => (await textOf(title)) === 'Drop a song here');
			assert.deepEqual(await deckPlaces(), before, 'after the load was cancelled');
			const isOn = await app.ui.executeScript<boolean>(
				`return document.querySelector('button[title="Eject"]').matches(':enabled');`
			);
			assert.equal(isOn, false, 'Eject has nothing left to do');
			await endTheHang(hung);
			assert.equal(await toastText(), '');
		}
	);

	it('lets every long message be read to its end at 200x150', async () => {
		await showDeck(200, 150);
		const long = path.join(app.dataDir, `${'another-very-long-name-'.repeat(5)}.mp3`);
		await writeFile(long, '');
		const readsToTheEnd = async () => {
			await app.ui.click(`${TOAST} button[aria-label="Show the whole message"]`);
			await waitUntil('the last word in sight', () =>
				app.ui.executeScript<boolean>(
					`const toast = document.querySelector(arguments[0]);
					const button = toast.querySelector('button[aria-expanded="true"]');
					if (button === null) return false;
					const text = document.getElementById(button.getAttribute('aria-controls'));
					text.scrollTop = text.scrollHeight;
					const range = document.createRange();
					range.selectNodeContents(text);
					const lastLine = [...range.getClientRects()].at(-1);
					const deck = document.querySelector('[data-deck-window]').getBoundingClientRect();
					// The box of the letters reaches a little past their line.
					return lastLine.bottom <= Math.min(text.getBoundingClientRect().bottom, deck.bottom) + 1;`,
					TOAST
				)
			);
		};
		await app.inspect.call('drop_files', { paths: [long] });
		await loadFile(long, false);
		await waitForToast(/another-very-long-name/);
		await readsToTheEnd();
		await dismissTheMessage();

		await refuseADrop();
		await readsToTheEnd();
		await dismissTheMessage();
		await pause();
	});

	it('fades out a paused song from where it is paused, and moves no control', async () => {
		const position = async () => Number((await deckState()).position);
		await showDeck(480, 208);
		await play();
		await waitUntil('the song to be a second in', async () => (await position()) > 1);
		await pause();
		const pausedAt = await position();
		const before = await deckPlaces();

		await clickButton('Fade out');

		await waitUntil('the song to play on', async () => (await position()) > pausedAt + 0.2);
		assert.equal((await deckState()).isPlaying, true);
		assert.ok((await position()) < pausedAt + FADE_OUT_SECONDS + 0.5);
		const remaining = seconds(await textOf('[data-testid="deck-remaining"]'));
		assert.ok(remaining > 0 && remaining < FADE_OUT_SECONDS, `the fade has ${remaining} s left`);
		assert.deepEqual(await deckPlaces(), before, 'while it fades');

		await waitUntil('the deck to empty', async () => (await deckState()).currentSong === null);
		await waitUntil(
			'the end of the countdown',
			async () => (await textOf('[data-testid="deck-remaining"]')) === '-0:00.0'
		);
		assert.deepEqual(await deckPlaces(), before, 'after the fade');
	});

	it('keeps Play and the slider usable at 240x224 while a long message shows', async () => {
		await showDeck(240, 224);
		await refuseADrop();

		await app.ui.click('button[title="Pause"]');
		await waitUntil('the deck to pause', async () => (await deckState()).isPlaying === false);
		const slider = await place('input[aria-label="Position in the song"]');
		await app.ui.clickAt({ x: slider.x + slider.width * 0.75, y: slider.y + slider.height / 2 });

		await waitUntil('the seek', async () => Number((await deckState()).position) > 30);
		assert.match(await toastText(), REFUSED, 'the message went before the controls were used');
	});

	it('opens a long message in full with its arrow at 240x224, and nothing under it moves', async () => {
		await showDeck(240, 224);
		await refuseADrop();
		const before = await deckPlaces();
		const closed = await place(TOAST);
		const arrow = `${TOAST} button[aria-label="Show the whole message"]`;

		await app.ui.click(arrow);

		await waitUntil('the message to open', async () => (await place(TOAST)).height > closed.height);
		const message = await app.ui.executeScript<{ cutOff: boolean; expanded: string }>(
			`const toast = document.querySelector(arguments[0]);
			const button = toast.querySelector('button[aria-expanded]');
			const text = document.getElementById(button.getAttribute('aria-controls'));
			return {
				cutOff: text.scrollHeight > text.clientHeight + 1,
				expanded: button.getAttribute('aria-expanded')
			};`,
			TOAST
		);
		assert.deepEqual(message, { cutOff: false, expanded: 'true' });
		assert.deepEqual(await deckPlaces(), before);
		await dismissTheMessage();
		await pause();
	});

	it('counts a message for each of two broken files, and closes both once a good song gets in', async () => {
		await showDeck(240, 224);
		const onTheDeck = await middleOf('[data-testid="deck-duration"]');

		await dropAt(empty, onTheDeck);
		await waitForToast(/empty\.mp3/);
		await dropAt(emptyTwo, onTheDeck);

		await waitUntil(
			'the second message to be counted',
			async () => (await waitingCount()) === '+1'
		);
		assert.equal(await shownToasts(), 1);

		await dropAt(other, onTheDeck);

		await waitUntil('the other song', async () => (await currentTitle()) === 'other');
		await waitForNoToast();
		assert.equal(await waitingCount(), '');
	});

	it('closes up at once when the X closes a message, so the next press closes the one that moved there', async () => {
		await showDeck(480, 320);
		const onTheDeck = await middleOf('[data-testid="deck-duration"]');
		const offTheMessages = await middleOf('input[aria-label="Volume"]');
		await dropBroken([empty, emptyTwo, emptyThree], onTheDeck);
		await waitUntil('the third message to be counted', async () => (await waitingCount()) === '+1');
		await toastsAreInPlace(app.ui);
		const onTheX = await middleOf(`${TOAST} button[aria-label="Dismiss"]`);
		/** Whether the countdown under the pointer holds, as it does on a hover. */
		const holdsUnderThePointer = () =>
			app.ui.executeScript<boolean>(
				`const toast = document.elementFromPoint(arguments[0], arguments[1])?.closest('[role="alert"]');
				return toast?.querySelector('.toast-ring')?.style.animationPlayState === 'paused';`,
				onTheX.x,
				onTheX.y
			);
		await app.ui.executeScript(
			`window.addEventListener(
				'pointermove',
				(event) => (window.pointerAt = { x: event.clientX, y: event.clientY }),
				true
			);
			return null;`
		);
		/** Whether the page has the pointer somewhere else than on the X, where the test left it. */
		const pointerWasTaken = () =>
			app.ui.executeScript<boolean>(
				'return window.pointerAt.x !== arguments[0] || window.pointerAt.y !== arguments[1];',
				Math.round(onTheX.x),
				Math.round(onTheX.y)
			);
		const showsAtRest = (count: number) =>
			waitUntil(`${count} messages at rest`, async () => (await toastsAtRest()) === count);
		const showsTwo = () => showsAtRest(2);

		// The second press comes while the messages still slide into their new places.
		await app.ui.doubleClick(onTheX);

		await showsAtRest(1);
		assert.equal(await waitingCount(), '');
		await waitUntil('the countdown of the message that moved there to hold', async () => {
			// When an app of another test file opens or closes its window, the page gets a move to where
			// the mouse of the display is, and the message rightly lets go. Only then it is put back, by
			// way of another place: the driver sends no move to where it last put the pointer.
			if (await pointerWasTaken()) {
				await app.ui.movePointer(offTheMessages, 0);
				await app.ui.movePointer(onTheX, 0);
			}
			return holdsUnderThePointer();
		});

		// The bottom message goes from under the pointer, so the page hears no pointer leave.
		await app.ui.movePointer(offTheMessages);
		await dropAt(emptyTwo, onTheDeck);
		await showsTwo();
		await app.ui.clickAt(
			await app.ui.executeScript<{ x: number; y: number }>(
				`const button = document.querySelectorAll('[data-module-toasts] button[aria-label="Dismiss"]')[1];
				const { x, y, width, height } = button.getBoundingClientRect();
				return { x: x + width / 2, y: y + height / 2 };`
			)
		);
		await waitUntil('one message', async () => (await shownToasts()) === 1);
		await app.ui.movePointer(offTheMessages);
		await dropAt(emptyThree, onTheDeck);
		await showsTwo();
		assert.equal(await waitingCount(), '');

		// The second press is held while the message that moves there is still on its way.
		await app.ui.movePointer(onTheX);
		await app.ui.clickAt(onTheX);
		await app.ui.drag(onTheX, onTheX);
		await waitForNoToast();
	});

	it('shows the whole of a message that slides up into the place of a closed one', async () => {
		const long = path.join(app.dataDir, `${'a-very-long-name-'.repeat(6)}.mp3`);
		await writeFile(long, '');
		/** Closes the top message, and tells whether the lowest one is painted whole right after. */
		const lowestIsWholeAfterClosingTheTop = async () => {
			await waitUntil('the messages at rest', async () => (await toastsAtRest()) !== null);
			// It is then still painted where it was, and what is cut off cannot be hit.
			return app.ui.executeScript<boolean>(
				`const toasts = document.querySelectorAll('[data-module-toasts] [data-toast-id]');
				const lowest = toasts[toasts.length - 1];
				toasts[0].querySelector('button[aria-label="Dismiss"]').click();
				return new Promise((resolve) => setTimeout(() => {
					const { x, bottom, width } = lowest.getBoundingClientRect();
					const hit = document.elementFromPoint(x + width / 2, bottom - 2);
					resolve(hit?.closest('[data-toast-id]') === lowest);
				}));`
			);
		};

		await showDeck(480, 320);
		const onTheDeck = await middleOf('[data-testid="deck-duration"]');
		await dropBroken([empty, emptyTwo], onTheDeck);
		await waitUntil('two messages', async () => (await shownToasts()) === 2);
		assert.ok(await lowestIsWholeAfterClosingTheTop(), 'the sliding message is cut off');

		// Under an opened message the stack can scroll, which cuts off what reaches past it.
		await showDeck(240, 440);
		const onTheNarrowDeck = await middleOf('[data-testid="deck-duration"]');
		await dropBroken([empty, long, emptyTwo], onTheNarrowDeck);
		await waitUntil('three messages', async () => (await shownToasts()) === 3);
		await waitUntil('the arrow', async () =>
			app.ui.executeScript<boolean>(
				`const arrow = document.querySelector('[data-module-toasts] [aria-expanded]');
				arrow?.click();
				return arrow !== null;`
			)
		);
		assert.ok(await lowestIsWholeAfterClosingTheTop(), 'it is cut off under an opened one');
	});

	it('closes the messages for a load that reads the same as the song in the deck', async () => {
		await showDeck(480, 208);
		const onTheDeck = await middleOf('[data-testid="deck-duration"]');
		const intros = ['a', 'b'].map((folder) => path.join(app.dataDir, folder, 'intro.wav'));
		for (const intro of intros) {
			await mkdir(path.dirname(intro));
			await writeFile(intro, silentWav(LONG_SONG_SECONDS));
		}
		const loadId = async () => (await deckState()).loadId;
		const loadsAnew = async (song: string) => {
			const before = await loadId();
			await dropAt(song, onTheDeck);
			await waitUntil('the load', async () => (await loadId()) !== before);
			assert.equal(await currentTitle(), 'intro');
		};
		await dropAt(intros[0], onTheDeck);
		await waitUntil('the first intro', async () => (await currentTitle()) === 'intro');

		await dropAt(empty, onTheDeck);
		await waitForToast(/empty\.mp3/);
		await dropAt(emptyTwo, onTheDeck);
		await waitUntil(
			'the second message to be counted',
			async () => (await waitingCount()) === '+1'
		);
		await loadsAnew(intros[1]);
		await waitForNoToast();
		assert.equal(await waitingCount(), '');

		await dropAt(empty, onTheDeck);
		await waitForToast(/empty\.mp3/);
		await loadsAnew(intros[1]);
		await waitForNoToast();
	});

	it('loads a file dropped on a message into the deck below it, and the message closes', async () => {
		await showDeck(480, 208);
		await app.inspect.call('drop_files', { paths: [empty] });
		await loadFile(empty, false);
		await waitForToast(/empty\.mp3/);

		await dropAt(other, await middleOf(TOAST));

		await waitUntil('the other song', async () => (await currentTitle()) === 'other');
		await waitForNoToast();
	});
});
