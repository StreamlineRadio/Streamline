import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { silentWav } from './silent-wav.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const SONG_SECONDS = 60;
const DECK_INTERFACE = 'streamline:deck@1';
const KEY_SEEK_SECONDS = 5;
/** How far from where a seek was asked the deck may be, in seconds, to be there. */
const SEEK_TOLERANCE = 0.15;
/** Long enough for a seek that was asked to show, and too short for a song to play this far. */
const NO_SEEK_WAIT_MS = 500;
/** The value WebDriver gives the key. */
const RIGHT = '\uE014';

type Place = { x: number; y: number; width: number; height: number };

const deckWindow = (id: string, x: number, zIndex: number, title = '') => ({
	id,
	moduleId: 'streamline.deck',
	title,
	x,
	y: 20,
	width: 480,
	height: 208,
	zIndex,
	minimized: false,
	settingsJson: '{}'
});

/** Every Deck window has a deck of its own, which follows the layout. */
describe('two deck windows in the app', () => {
	let dataDir: string;
	let app: RunningApp;
	let first: string;
	let second: string;
	let empty: string;

	const inWindow = (deckId: string, selector: string) => `[data-window-id="${deckId}"] ${selector}`;

	const start = async () => {
		await app?.stop();
		app = await startApp({ dataDir, environment: { STREAMLINE_AUDIO_BACKEND: 'null' } });
		await waitUntil(
			'both deck windows',
			async () =>
				app.ui.executeScript<boolean>(
					`return document.querySelectorAll('[data-deck-window] [data-testid="deck-duration"]').length === 2`
				),
			SHELL_TIMEOUT_MS
		);
	};

	const saveLayout = (...instances: ReturnType<typeof deckWindow>[]) =>
		app.inspect.call('rpc', {
			command: 'layout_save',
			args: {
				layout: {
					id: 'main',
					name: 'Main',
					isActive: true,
					createdAt: 0,
					updatedAt: 0,
					instances
				}
			}
		});

	/** The state of the deck, or null when the store has none. */
	const deckState = async (deckId: string): Promise<Record<string, unknown> | null> => {
		const entries = await app.inspect.call<unknown>('store_dump');
		const entry = Array.isArray(entries)
			? entries.find(
					(candidate) =>
						isRecord(candidate) &&
						candidate.instance === deckId &&
						candidate.interface === DECK_INTERFACE
				)
			: undefined;
		return isRecord(entry) && isRecord(entry.state) ? entry.state : null;
	};

	const songOf = async (deckId: string) => {
		const currentSong = (await deckState(deckId))?.currentSong;
		return isRecord(currentSong) ? currentSong.title : null;
	};

	const positionOf = async (deckId: string) => Number((await deckState(deckId))?.position);

	const isPlaying = async (deckId: string) => (await deckState(deckId))?.isPlaying === true;

	const windowTitle = (deckId: string) =>
		app.ui.executeScript<string | null>(
			`return document.querySelector('[data-window-id="${deckId}"]')?.getAttribute('aria-label') ?? null`
		);

	const middleOf = async (selector: string) => {
		const { x, y, width, height } = await app.ui.executeScript<Place>(
			`const { x, y, width, height } = document.querySelector(arguments[0]).getBoundingClientRect();
			return { x, y, width, height };`,
			selector
		);
		return { x: x + width / 2, y: y + height / 2 };
	};

	/** A drop of `song` on the middle of the time display of the deck window, as a user drops it. */
	const dropOn = async (deckId: string, song: string) =>
		app.inspect.call('drop_files', {
			paths: [song],
			at: { ...(await middleOf(inWindow(deckId, '[data-testid="deck-duration"]'))), shift: false }
		});

	const clickPlay = async (deckId: string) => {
		const button = inWindow(deckId, 'button[title="Play"]:enabled');
		await waitUntil(`the Play button of ${deckId}`, () =>
			app.ui.executeScript<boolean>('return document.querySelector(arguments[0]) !== null', button)
		);
		await app.ui.click(button);
		await waitUntil(`${deckId} to play`, () => isPlaying(deckId));
	};

	const pause = async (deckId: string) => {
		await app.ui.click(inWindow(deckId, 'button[title="Pause"]'));
		await waitUntil(`${deckId} to pause`, async () => !(await isPlaying(deckId)));
	};

	const playsOn = (deckId: string, from: number) =>
		waitUntil(`${deckId} to play on`, async () => (await positionOf(deckId)) > from + 0.1);

	const loadAndPlay = async (deckId: string, song: string, title: string) => {
		await dropOn(deckId, song);
		await waitUntil(`${title} in ${deckId}`, async () => (await songOf(deckId)) === title);
		await clickPlay(deckId);
	};

	/** Where the title and every control of the deck window are, and how big. */
	const controlPlaces = (deckId: string) =>
		app.ui.executeScript<Record<string, Place>>(
			`const deck = document.querySelector(arguments[0]);
			const place = (selector) => {
				const { x, y, width, height } = deck.querySelector(selector).getBoundingClientRect();
				return { x, y, width, height };
			};
			return {
				title: place('[data-testid="deck-title"]'),
				loadingLine: place('[data-testid="deck-loading-next"]'),
				position: place('[data-testid="deck-position"]'),
				duration: place('[data-testid="deck-duration"]'),
				play: place('button[title="Play"], button[title="Pause"]'),
				fadeOut: place('button[title="Fade out"]'),
				slider: place('input[aria-label="Position in the song"]'),
				volume: place('input[aria-label="Volume"]'),
				meter: place('[data-channel="0"]')
			};`,
			inWindow(deckId, '[data-deck-window]')
		);

	const toastText = (deckId: string) =>
		app.ui.executeScript<string>(
			'return document.querySelector(arguments[0])?.textContent ?? ""',
			inWindow(deckId, '[data-module-toasts] [role="alert"]')
		);

	/** Whether the message has slid in all the way. Before that its X can be outside the window. */
	const toastIsInPlace = (deckId: string) =>
		app.ui.executeScript<boolean>(
			`const toast = document.querySelector(arguments[0]);
			const layer = toast.closest('[data-module-toasts]');
			return toast.getAnimations().length === 0 &&
				toast.getBoundingClientRect().x === layer.getBoundingClientRect().x;`,
			inWindow(deckId, '[data-module-toasts] [data-toast-id]')
		);

	before(
		async () => {
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			first = path.join(dataDir, 'first.wav');
			second = path.join(dataDir, 'second.wav');
			empty = path.join(dataDir, 'empty.mp3');
			await writeFile(first, silentWav(SONG_SECONDS));
			await writeFile(second, silentWav(SONG_SECONDS));
			await writeFile(empty, '');
			app = await startApp({ dataDir, environment: { STREAMLINE_AUDIO_BACKEND: 'null' } });
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			await saveLayout(deckWindow('deck-1', 20, 1), deckWindow('deck-2', 520, 2));
			await app.ui.reload();
			await waitUntil('both decks', async () => (await windowTitle('deck-2')) === 'Deck: B');
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	it('gives each deck window a deck and a letter of its own', async () => {
		assert.equal(await windowTitle('deck-1'), 'Deck: A');
		assert.equal(await windowTitle('deck-2'), 'Deck: B');
		const [deckA, deckB] = [await deckState('deck-1'), await deckState('deck-2')];
		assert.ok(deckA && deckB, 'both decks are in the store');
		assert.notEqual(deckA.meter, deckB.meter);
	});

	it('plays two dropped songs at the same time, each in its own window', async () => {
		await loadAndPlay('deck-1', first, 'first');
		await loadAndPlay('deck-2', second, 'second');

		await playsOn('deck-1', await positionOf('deck-1'));
		await playsOn('deck-2', await positionOf('deck-2'));
		assert.equal(await isPlaying('deck-1'), true);
		assert.match(
			await app.ui.executeScript<string>(
				'return document.querySelector(arguments[0]).textContent',
				inWindow('deck-2', '[data-testid="deck-title"]')
			),
			/second/
		);
	});

	it('pauses one deck while the other plays on', async () => {
		await pause('deck-1');

		await playsOn('deck-2', await positionOf('deck-2'));
		assert.equal(await isPlaying('deck-1'), false);
	});

	it('shows a broken file in the window it was dropped on only, and no control moves', async () => {
		await pause('deck-2');
		const before = { a: await controlPlaces('deck-1'), b: await controlPlaces('deck-2') };

		await dropOn('deck-2', empty);
		await waitUntil(
			'the message in deck B',
			async () => /empty\.mp3/.test(await toastText('deck-2')) && (await toastIsInPlace('deck-2'))
		);

		assert.equal(await toastText('deck-1'), '');
		assert.deepEqual(
			{ a: await controlPlaces('deck-1'), b: await controlPlaces('deck-2') },
			before
		);
		assert.equal(await songOf('deck-2'), 'second');
		await app.ui.click(inWindow('deck-2', '[data-module-toasts] button[aria-label="Dismiss"]'));
		await waitUntil('no message', async () => (await toastText('deck-2')) === '');
		assert.deepEqual(
			{ a: await controlPlaces('deck-1'), b: await controlPlaces('deck-2') },
			before
		);
	});

	it('seeks the deck whose window is in focus with the arrow keys, and not the other', async () => {
		const [fromA, fromB] = [await positionOf('deck-1'), await positionOf('deck-2')];

		await app.ui.click(inWindow('deck-2', '[data-drag-handle]'));
		await app.ui.press(RIGHT);

		await waitUntil(
			'the seek of deck B',
			async () =>
				Math.abs((await positionOf('deck-2')) - (fromB + KEY_SEEK_SECONDS)) < SEEK_TOLERANCE
		);
		await new Promise((resolve) => setTimeout(resolve, NO_SEEK_WAIT_MS));
		assert.equal(await positionOf('deck-1'), fromA);
	});

	it('opens both windows with the same letters after a restart, on empty decks', async () => {
		await start();

		assert.equal(await windowTitle('deck-1'), 'Deck: A');
		assert.equal(await windowTitle('deck-2'), 'Deck: B');
		assert.equal(await songOf('deck-1'), null);
		assert.equal(await songOf('deck-2'), null);
	});

	it('stops deck B when it leaves the layout, while deck A plays on', async () => {
		await loadAndPlay('deck-1', first, 'first');
		await loadAndPlay('deck-2', second, 'second');

		await saveLayout(deckWindow('deck-1', 20, 1, 'A'));

		await waitUntil('deck B to leave the store', async () => (await deckState('deck-2')) === null);
		await playsOn('deck-1', await positionOf('deck-1'));
		assert.equal(await isPlaying('deck-1'), true);
	});
});
