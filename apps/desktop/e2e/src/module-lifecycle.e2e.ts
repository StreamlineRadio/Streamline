import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { launchAgain, startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { windowShowsDialog } from './dialogs.ts';
import { COMPILE_TIMEOUT_MS } from './load-module.ts';
import { packModule } from './module-package.ts';
import { silentWav } from './silent-wav.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
const SONG_SECONDS = 60;
const DECK = 'streamline.deck';
const ENCODERS = 'streamline.encoders';
const LIBRARY = 'streamline.library';
const LOCAL_OUTPUT = 'streamline.local-output';
const JINGLES = 'com.example.jingles';
const DECK_INTERFACE = 'streamline:deck@1';
const PLAYLIST_INTERFACE = 'com.example:playlist@1';
/** The `index.js` of the jingles, and that of a module that shows nothing. */
const JINGLES_SCRIPT = `export const mount = (element) => (element.textContent = 'jingles');`;
const EMPTY_SCRIPT = 'export const mount = () => {};';
const DECK_PLAYS = 'A deck is playing. If you turn the Deck off, it stops at once.';
const CRASHED = 'This module crashed and has stopped.';

type Place = { x: number; y: number; width: number; height: number; zIndex: string };

const moduleWindow = (id: string, moduleId: string, x: number, y: number, zIndex: number) => ({
	id,
	moduleId,
	title: '',
	x,
	y,
	width: 420,
	height: 240,
	zIndex,
	minimized: false,
	settingsJson: '{}'
});

/** Modules that the user turns off, hides, loads again after a crash, and misses, also for each other. */
describe('the modules in the app', () => {
	let dataDir: string;
	let packageFile: string;
	let app: RunningApp;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);
	const rpc = <T>(command: string, args: object) => app.inspect.call<T>('rpc', { command, args });
	const setEnabled = (moduleId: string, enabled: boolean) =>
		rpc<boolean>('module_set_enabled', { moduleId, enabled });
	const setHidden = (moduleId: string, hidden: boolean) =>
		rpc('module_set_hidden', { moduleId, hidden });

	/** Where each window is, by its id, and its place in the order of the windows. */
	const places = () =>
		run<Record<string, Place>>(
			`return Object.fromEntries([...document.querySelectorAll('[data-window-id]')].map((section) => {
				const { x, y, width, height } = section.getBoundingClientRect();
				return [section.dataset.windowId, { x, y, width, height, zIndex: section.style.zIndex }];
			}));`
		);

	const windowsAre = (what: string, ...ids: string[]) =>
		waitUntil(what, async () => {
			const shown = Object.keys(await places()).sort();
			return JSON.stringify(shown) === JSON.stringify(ids.sort());
		});

	/** Takes the windows of a module away with `leave` and gets them back with `back`: nothing moves. */
	const leavesAndComesBack = async (
		windowId: string,
		leave: () => Promise<unknown>,
		back: () => Promise<unknown>
	) => {
		const before = await places();
		const { [windowId]: gone, ...others } = before;
		assert.ok(gone, `${windowId} is on screen`);

		await leave();
		await windowsAre(`${windowId} to go`, ...Object.keys(others));
		assert.deepEqual(await places(), others);

		await back();
		await windowsAre(`${windowId} to come back`, ...Object.keys(before));
		assert.deepEqual(await places(), before);
	};

	const deckState = async (): Promise<Record<string, unknown>> => {
		const entries = await app.inspect.call<unknown[]>('store_dump');
		const deck = entries.find(
			(entry) =>
				isRecord(entry) && entry.interface === DECK_INTERFACE && entry.instance === 'deck-1'
		);
		return isRecord(deck) && isRecord(deck.state) ? deck.state : {};
	};
	const deckIsPlaying = async () => (await deckState()).isPlaying === true;

	const dropSongOnDeck = async () => {
		const [x, y] = await run<[number, number]>(
			`const { x, y, width, height } = document
				.querySelector('[data-window-id="deck-1"] [data-testid="deck-duration"]')
				.getBoundingClientRect();
			return [x + width / 2, y + height / 2];`
		);
		await app.inspect.call('drop_files', {
			paths: [path.join(dataDir, 'song.wav')],
			at: { x, y, shift: false }
		});
		await waitUntil('the song', async () => (await deckState()).isReady === true);
	};

	/** Asks to turn the module off, and presses `label` in the question that must come. */
	const turnOffAndPress = async (moduleId: string, message: string, label: string) => {
		const answered = setEnabled(moduleId, false);
		await waitUntil('the question', () => windowShowsDialog(app.ui));
		const question = await run<{
			message: string;
			isRed: boolean;
			redButtons: string[];
			focused: string;
		}>(
			`const message = document.querySelector('[role="dialog"] p');
			const buttons = [...document.querySelectorAll('[role="dialog"] button')];
			return {
				message: message.textContent.trim(),
				isRed: message.classList.contains('text-danger-300'),
				redButtons: buttons
					.filter((button) => button.classList.contains('bg-danger-500'))
					.map((button) => button.textContent.trim()),
				focused: document.activeElement.textContent.trim()
			};`
		);
		assert.deepEqual(question, {
			message,
			isRed: true,
			redButtons: ['Turn off'],
			focused: 'Cancel'
		});
		await run(
			`[...document.querySelectorAll('[role="dialog"] button')]
				.find((button) => button.textContent.trim() === arguments[0])
				.click();
			return null;`,
			label
		);
		return answered;
	};

	/** What the page shows of the jingles, in a window of the app or in its own. */
	const jingles = (scope: string) =>
		run<{ frame: Place | null; text: string; button: boolean }>(
			`const root = document.querySelector(arguments[0]);
			const frame = root.querySelector('iframe:not(.invisible)');
			const rect = frame?.getBoundingClientRect();
			return {
				frame: rect ? { x: rect.x, y: rect.y, width: rect.width, height: rect.height } : null,
				text: root.querySelector('[role="status"]').textContent.trim(),
				button: [...root.querySelectorAll('button')].some(({ textContent }) => textContent.trim() === 'Load again')
			};`,
			scope
		);
	const inApp = '[data-window-id="jingles-1"]';
	const installJingles = () => app.inspect.call('load_module', { path: packageFile });
	/** The lines of the placeholder, when that is what the window of the jingles shows. */
	const placeholder = () =>
		run<string[] | null>(
			`const status = document.querySelector(arguments[0] + ' [role="group"] [role="status"]');
			return status && [...status.querySelectorAll('p')].map((line) => line.textContent.trim());`,
			inApp
		);
	const jinglesRun = (scope: string) =>
		waitUntil(
			'the jingles',
			async () => {
				const shown = await jingles(scope);
				return shown.frame && !shown.button && shown;
			},
			COMPILE_TIMEOUT_MS
		);
	const jinglesStopped = (scope: string) =>
		waitUntil('the jingles to say that they stopped', async () => {
			const { frame, text, button } = await jingles(scope);
			return !frame && button && text === CRASHED;
		});
	const loadAgain = (scope: string) =>
		run(
			`[...document.querySelector(arguments[0]).querySelectorAll('button')]
				.find(({ textContent }) => textContent.trim() === 'Load again')
				.click();
			return null;`,
			scope
		);

	const popOut = async () => {
		const before = await app.ui.windows();
		await app.inspect.call('pop_out_module', { instanceId: 'jingles-1', moduleId: JINGLES });
		return waitUntil('its window', async () =>
			(await app.ui.windows()).find((handle) => !before.includes(handle))
		);
	};

	const start = async () => {
		app = await startApp({
			dataDir,
			environment: { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: 'en' }
		});
		await waitUntil(
			'the menu bar',
			async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
			SHELL_TIMEOUT_MS
		);
	};

	before(
		async () => {
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			await writeFile(path.join(dataDir, 'song.wav'), silentWav(SONG_SECONDS));
			packageFile = path.join(dataDir, 'jingles.slplugin');
			await writeFile(
				packageFile,
				packModule(JINGLES, { 'index.js': JINGLES_SCRIPT }, { controls: [DECK_INTERFACE] })
			);
			await start();
			await installJingles();
			await rpc('layout_save', {
				layout: {
					id: 'e2e',
					name: 'E2E',
					isActive: true,
					createdAt: 0,
					updatedAt: 0,
					instances: [
						moduleWindow('deck-1', DECK, 16, 16, 1),
						moduleWindow('encoders-1', ENCODERS, 300, 100, 2),
						moduleWindow('library-1', LIBRARY, 450, 270, 3),
						moduleWindow('jingles-1', JINGLES, 16, 270, 4)
					]
				}
			});
			await app.ui.reload();
			await windowsAre('every window', 'deck-1', 'encoders-1', 'library-1', 'jingles-1');
			await jinglesRun(inApp);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	it('takes the windows of a module that is turned off or hidden away, and nothing moves', async () => {
		for (const [windowId, moduleId] of [
			['encoders-1', ENCODERS],
			['library-1', LIBRARY],
			['jingles-1', JINGLES],
			['deck-1', DECK]
		]) {
			await leavesAndComesBack(
				windowId,
				async () => assert.equal(await setEnabled(moduleId, false), true),
				() => setEnabled(moduleId, true)
			);
			await leavesAndComesBack(
				windowId,
				() => setHidden(moduleId, true),
				() => setHidden(moduleId, false)
			);
		}
		await jinglesRun(inApp);
	});

	it('asks in red before it turns off the Encoders while they are on air', async () => {
		const message = 'You are on air. If you turn the Encoders off, the stream stops.';
		const before = await places();
		await app.inspect.call('set_on_air', { encoderId: 'main', onAir: true });

		assert.equal(await turnOffAndPress(ENCODERS, message, 'Cancel'), false);
		assert.deepEqual(await places(), before);

		assert.equal(await turnOffAndPress(ENCODERS, message, 'Turn off'), true);
		await windowsAre('the Encoders to go', 'deck-1', 'library-1', 'jingles-1');
		await app.inspect.call('set_on_air', { encoderId: 'main', onAir: false });
		await setEnabled(ENCODERS, true);
		await windowsAre('the Encoders', 'deck-1', 'encoders-1', 'library-1', 'jingles-1');
	});

	it('asks in red before it turns off the Local Output while this computer would go silent', async () => {
		const message =
			'If you turn the Local Output off, this computer goes silent. The stream goes on.';
		const before = await places();
		// The null backend has no device to open.
		await app.inspect.call('open_fake_device', { id: 'speakers' });
		assert.equal(await setEnabled(LOCAL_OUTPUT, false), true, 'it has no window, so it is silent');
		await setEnabled(LOCAL_OUTPUT, true);
		const { id } = await rpc<{ id: string }>('layout_add_instance', {
			moduleId: LOCAL_OUTPUT,
			place: { x: 16, y: 16, width: 420, height: 240 }
		});

		const press = (label: string) => turnOffAndPress(LOCAL_OUTPUT, message, label);

		assert.equal(await press('Cancel'), false);
		assert.deepEqual(await places(), before);

		assert.equal(await press('Turn off'), true);
		assert.deepEqual(await places(), before);
		await setEnabled(LOCAL_OUTPUT, true);
		await rpc('layout_remove_instance', { instanceId: id });
	});

	it('lets a module that may control the Deck do so, until the Deck is turned off', async () => {
		const send = (windowId: string, method: string, payload: object = {}) =>
			rpc('module_rpc', {
				windowId,
				instanceId: 'deck-1',
				interface: DECK_INTERFACE,
				method,
				payload
			});
		await dropSongOnDeck();

		assert.equal(await send('jingles-1', 'play'), null);
		await waitUntil('the deck to play', deckIsPlaying);
		await assert.rejects(send('jingles-1', 'load', { song: 'none' }), /playing/);
		await assert.rejects(send('nobody', 'stop'), /unavailable/);
		await send('jingles-1', 'stop');
		await waitUntil('the deck to stop at its start', async () => {
			const { isPlaying, position, currentSong } = await deckState();
			return isPlaying === false && position === 0 && currentSong !== null;
		});
		await assert.rejects(send('jingles-1', 'load', { song: 'none' }), /unknownSong/);
		await send('jingles-1', 'eject');
		await waitUntil('the empty deck', async () => (await deckState()).currentSong === null);

		await setEnabled(DECK, false);
		await assert.rejects(send('jingles-1', 'play'), /unavailable/);
		await setEnabled(DECK, true);
		await waitUntil('the deck again', async () => (await deckState()).currentSong === null);
		assert.equal(await send('jingles-1', 'play'), null);
		await windowsAre('every window', 'deck-1', 'encoders-1', 'library-1', 'jingles-1');
	});

	it('asks in red before it turns off a Deck that plays, and hides it without a question', async () => {
		await dropSongOnDeck();
		const play = '[data-window-id="deck-1"] button[title="Play"]:enabled';
		await waitUntil('the Play button', () =>
			run<boolean>('return document.querySelector(arguments[0]) !== null', play)
		);
		await app.ui.click(play);
		await waitUntil('the deck to play', deckIsPlaying);

		await setHidden(DECK, true);
		await windowsAre('the Deck to go', 'encoders-1', 'library-1', 'jingles-1');
		assert.equal(await deckIsPlaying(), true);
		await setHidden(DECK, false);
		await windowsAre('the Deck', 'deck-1', 'encoders-1', 'library-1', 'jingles-1');

		assert.equal(await turnOffAndPress(DECK, DECK_PLAYS, 'Cancel'), false);
		assert.equal(await deckIsPlaying(), true);

		assert.equal(await turnOffAndPress(DECK, DECK_PLAYS, 'Turn off'), true);
		assert.equal(await deckIsPlaying(), false);
		await windowsAre('the Deck to go', 'encoders-1', 'library-1', 'jingles-1');
	});

	it('shows the window that installs a plugin after a question of the app, not under it', async () => {
		await setEnabled(DECK, true);
		await windowsAre('the Deck', 'deck-1', 'encoders-1', 'library-1', 'jingles-1');
		await dropSongOnDeck();
		const play = '[data-window-id="deck-1"] button[title="Play"]:enabled';
		await waitUntil('the Play button', () =>
			run<boolean>('return document.querySelector(arguments[0]) !== null', play)
		);
		await app.ui.click(play);
		await waitUntil('the deck to play', deckIsPlaying);
		/** The titles of all dialogs, and what has the focus in which one. */
		const dialogs = () =>
			run<{ titles: string[]; focused: string }>(
				`const titleOf = (dialog) =>
					document.getElementById(dialog.getAttribute('aria-labelledby')).textContent.trim();
				const focused = document.activeElement;
				const owner = focused.closest('[role="dialog"]');
				return {
					titles: [...document.querySelectorAll('[role="dialog"]')].map(titleOf),
					focused: owner && titleOf(owner) + ': ' + focused.innerText.trim()
				};`
			);
		const dialogsBecome = async (titles: string[], focused: string) => {
			const expected = JSON.stringify({ titles, focused });
			let last = '';
			await waitUntil(expected, async () => {
				const { titles: shown, focused: inFocus } = await dialogs();
				last = JSON.stringify({ titles: shown, focused: inFocus });
				return last === expected;
			}).catch((err: unknown) => assert.fail(`${String(err)}, there is ${last}`));
		};
		const QUESTION = 'Turn off the Deck';
		const INSTALL = 'Install a plugin';

		const first = setEnabled(DECK, false);
		await dialogsBecome([QUESTION], `${QUESTION}: Cancel`);
		const launch = await launchAgain(dataDir, [packageFile], dataDir);
		assert.equal(launch.exitCode, 0, launch.output);
		await sleep(1000);
		await dialogsBecome([QUESTION], `${QUESTION}: Cancel`);
		await app.ui.press(KEYS.escape);
		assert.equal(await first, false);
		await dialogsBecome([INSTALL], `${INSTALL}: Cancel`);

		// A question that comes while the window is there goes on top of it.
		const installWindowWaits = () =>
			run<boolean>(`return document.querySelector('[role="dialog"]').inert;`);
		const second = setEnabled(DECK, false);
		await dialogsBecome([INSTALL, QUESTION], `${QUESTION}: Cancel`);
		assert.equal(await installWindowWaits(), true);
		await app.ui.press(KEYS.escape);
		assert.equal(await second, false);
		await dialogsBecome([INSTALL], `${INSTALL}: Cancel`);
		assert.equal(await installWindowWaits(), false);
		// Its button, which has the focus again, closes it.
		const { x, y, width, height } = await run<Place>(
			'return document.activeElement.getBoundingClientRect().toJSON();'
		);
		await app.ui.clickAt({ x: x + width / 2, y: y + height / 2 });

		await waitUntil('no dialog', async () => (await dialogs()).titles.length === 0);
		assert.equal(await deckIsPlaying(), true);
		assert.equal(await turnOffAndPress(DECK, DECK_PLAYS, 'Turn off'), true);
		await windowsAre('the Deck to go', 'encoders-1', 'library-1', 'jingles-1');
	});

	it('says that a module crashed, and loads it again when the user asks', async () => {
		const before = { windows: await places(), jingles: await jinglesRun(inApp) };

		await app.inspect.call('crash_module', { windowId: 'jingles-1' });
		await jinglesStopped(inApp);
		assert.deepEqual(await places(), before.windows);
		await setEnabled(JINGLES, false);
		await setEnabled(JINGLES, true);
		await windowsAre('the jingles', 'encoders-1', 'library-1', 'jingles-1');
		await jinglesStopped(inApp);

		await loadAgain(inApp);

		assert.deepEqual(await jinglesRun(inApp), before.jingles);
		assert.deepEqual(await places(), before.windows);
	});

	it('says so in a window of its own too, which closes when the module is turned off', async () => {
		const [mainWindow] = await app.ui.windows();
		await app.ui.switchToWindow(await popOut());
		await jinglesRun('main');

		await app.inspect.call('crash_module', { windowId: 'jingles-1' });
		await jinglesStopped('main');
		await loadAgain('main');
		await jinglesRun('main');

		await app.ui.switchToWindow(mainWindow);
		await setEnabled(JINGLES, false);
		await waitUntil('its window to close', async () => (await app.ui.windows()).length === 1);
		await setEnabled(JINGLES, true);
		await jinglesRun(inApp);
	});

	it(
		'starts with the windows that were on screen when it closed',
		{ timeout: 90_000 },
		async () => {
			await setHidden(LIBRARY, true);
			await app.stop();

			await start();

			await windowsAre('the windows', 'encoders-1', 'jingles-1');
			await setHidden(LIBRARY, false);
			await setEnabled(DECK, true);
			await windowsAre('every window', 'deck-1', 'encoders-1', 'library-1', 'jingles-1');
			assert.equal(await deckIsPlaying(), false);
			await waitUntil('the message of the module that is gone', async () =>
				(await jingles(inApp)).text.includes("isn't installed")
			);
		}
	);

	it(
		'keeps the place of a module that is gone, also one that was turned off, until it is back',
		{ timeout: 90_000 },
		async () => {
			await installJingles();
			await jinglesRun(inApp);
			const before = await places();
			await setEnabled(JINGLES, false);
			await app.stop();

			await start();

			await windowsAre('every window', 'deck-1', 'encoders-1', 'library-1', 'jingles-1');
			const lines = await waitUntil('the placeholder', placeholder);
			assert.deepEqual(lines, ["This module isn't installed.", 'E2E', JINGLES]);
			assert.deepEqual(await places(), before);

			await installJingles();
			await windowsAre('the jingles to go', 'deck-1', 'encoders-1', 'library-1');
			await setEnabled(JINGLES, true);

			await jinglesRun(inApp);
			assert.equal(await placeholder(), null);
			assert.deepEqual(await places(), before);
		}
	);

	it(
		'waits for a module that brings the interface it needs, and says which one that is',
		{ timeout: 90_000 },
		async () => {
			const before = await places();
			const load = async (name: string, module: Buffer) => {
				const file = path.join(dataDir, name);
				await writeFile(file, module);
				await app.inspect.call('load_module', { path: file });
			};
			const playlist = (songs: string) => ({
				[PLAYLIST_INTERFACE]: `package com-example:playlist@1.0.0;
					interface state { record fields { songs: ${songs} } }`
			});

			await load(
				'needs-a-playlist.slplugin',
				packModule(JINGLES, { 'index.js': JINGLES_SCRIPT }, { controls: [PLAYLIST_INTERFACE] })
			);

			assert.deepEqual(await waitUntil('the placeholder', placeholder), [
				`This module needs a module that offers ${PLAYLIST_INTERFACE}. There is none now that can run. This module starts by itself once there is one.`
			]);
			assert.deepEqual(await places(), before);

			await load(
				'playlist.slplugin',
				packModule(
					'com.example.playlist',
					{ 'index.js': EMPTY_SCRIPT },
					{ brings: playlist('list<string>') }
				)
			);

			await jinglesRun(inApp);
			assert.equal(await placeholder(), null);
			assert.deepEqual(await places(), before);

			await load(
				'another-playlist.slplugin',
				packModule(JINGLES, { 'index.js': JINGLES_SCRIPT }, { brings: playlist('u32') })
			);

			assert.deepEqual(await waitUntil('the placeholder', placeholder), [
				`This module can't run next to com.example.playlist: they have different versions of ${PLAYLIST_INTERFACE}.`
			]);
			assert.deepEqual(await places(), before);

			await load(
				'needs-a-newer-app.slplugin',
				packModule(JINGLES, { 'index.js': JINGLES_SCRIPT }, { controls: ['streamline:deck@2'] })
			);

			const newerApp =
				"This module needs streamline:deck@2. This version of Streamline doesn't have it, a newer one may.";
			await waitUntil('the other text', async () => (await placeholder())?.[0] === newerApp);
			assert.deepEqual(await places(), before);
		}
	);
});
