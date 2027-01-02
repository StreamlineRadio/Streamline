import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { dialogsArePlaced, dialogsOf } from './dialogs.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { silentWav } from './silent-wav.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
const SONG_SECONDS = 60;
/** The app writes the layout half a second after its last change, and the test closes the app. */
const LAYOUT_SAVED_MS = 1_500;
/** Long enough for a seek that was asked to show, and too short for a song to play this far. */
const NO_SEEK_WAIT_MS = 500;
const KEY_SEEK_SECONDS = 5;
/** The title bar and the borders around it. */
const MINIMIZED_HEIGHT = 34;

/** A module that is not installed: its window is a placeholder. */
const GONE = 'com.example.gone';

type Place = { x: number; y: number; width: number; height: number };

const moduleWindow = (id: string, moduleId: string, place: Place, zIndex: number) => ({
	id,
	moduleId,
	title: '',
	...place,
	zIndex,
	minimized: false,
	settingsJson: '{}'
});

const DECK_PLACE = { x: 16, y: 16, width: 480, height: 208 };
const WINDOWS = [
	moduleWindow('deck', 'streamline.deck', DECK_PLACE, 1),
	moduleWindow('library', 'streamline.library', { x: 512, y: 16, width: 472, height: 400 }, 2),
	moduleWindow('gone', GONE, { x: 16, y: 240, width: 300, height: 200 }, 3)
];

const TITLE = 'button[data-drag-handle]';
const NAME_FIELD = 'input[aria-label="Window name"]';
const inWindow = (id: string, selector: string) => `[data-window-id="${id}"] ${selector}`;

describe('renaming and minimizing module windows in the app', () => {
	let dataDir: string;
	let app: RunningApp;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);

	/** Where what matches each selector is on the screen. */
	const placesOf = (...selectors: string[]) =>
		run<Place[]>(
			`return arguments[0].map((selector) => {
				const { x, y, width, height } = document.querySelector(selector).getBoundingClientRect();
				return { x, y, width, height };
			});`,
			selectors
		);
	const windowPlaces = (...ids: string[]) =>
		placesOf(...ids.map((id) => `[data-window-id="${id}"]`));

	const middleOf = async (selector: string) => {
		const [{ x, y, width, height }] = await placesOf(selector);
		return { x: x + width / 2, y: y + height / 2 };
	};

	const isThere = (selector: string) =>
		run<boolean>('return document.querySelector(arguments[0]) !== null;', selector);
	const hasFocus = (selector: string) =>
		run<boolean>('return document.activeElement?.matches(arguments[0]) ?? false;', selector);
	const windowTitle = (id: string) =>
		run<string>(
			'return document.querySelector(arguments[0]).getAttribute("aria-label");',
			`[data-window-id="${id}"]`
		);

	const deckState = async (): Promise<Record<string, unknown>> => {
		const entries = await app.inspect.call<unknown[]>('store_dump');
		const deck = entries.find(
			(entry) =>
				isRecord(entry) && entry.interface === 'streamline:deck@1' && entry.instance === 'deck'
		);
		return isRecord(deck) && isRecord(deck.state) ? deck.state : {};
	};
	const positionOfDeck = async () => Number((await deckState()).position);

	/** What the host has of a window, which is what it saves. */
	const savedWindow = async (id: string) => {
		const layout = await app.inspect.call<unknown>('rpc', { command: 'layout_active', args: {} });
		assert.ok(isRecord(layout) && Array.isArray(layout.instances));
		return layout.instances.filter(isRecord).find((instance) => instance.id === id);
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
		await app.ui.resizeWindow(1280, 800);
	};

	const windowsShow = async () => {
		await waitUntil('the windows', () => isThere('[data-window-id="gone"]'));
		await ignoreFocusLossOfTheSystem(app);
	};

	before(
		async () => {
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			await writeFile(path.join(dataDir, 'song.wav'), silentWav(SONG_SECONDS));
			await start();
			await app.inspect.call('rpc', {
				command: 'layout_save',
				args: {
					layout: {
						id: 'e2e',
						name: 'E2E',
						isActive: true,
						createdAt: 0,
						updatedAt: 0,
						instances: WINDOWS
					}
				}
			});
			await app.ui.reload();
			await windowsShow();
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	it('renames a window with the keyboard, and nothing in its title bar moves', async () => {
		const parts = [
			'[data-window-id="deck"]',
			'[data-window-id="library"]',
			inWindow('deck', 'button[title="Minimize"]'),
			inWindow('deck', 'button[title="Close window"]')
		];
		const before = await placesOf(...parts);
		await app.ui.click(inWindow('deck', TITLE));
		assert.equal(await hasFocus(inWindow('deck', TITLE)), true);
		assert.equal(await isThere(NAME_FIELD), false);

		await app.ui.press(KEYS.enter);
		await waitUntil('the field', () => hasFocus(inWindow('deck', NAME_FIELD)));
		assert.deepEqual(await placesOf(...parts), before);
		await app.ui.typeInFocused('Studio 1');
		await app.ui.press(KEYS.enter);

		await waitUntil('the name', async () => (await windowTitle('deck')) === 'Deck: Studio 1');
		await waitUntil('the focus on the title', () => hasFocus(inWindow('deck', TITLE)));
		assert.equal((await savedWindow('deck'))?.title, 'Studio 1');
		assert.deepEqual(await placesOf(...parts), before);
	});

	it('leaves the window where it is when the mouse selects in the field and goes past the edge', async () => {
		const before = await windowPlaces('deck', 'library');
		await app.ui.press(KEYS.enter);
		await waitUntil('the field', () => hasFocus(inWindow('deck', NAME_FIELD)));
		const [{ x, y, width, height }] = await placesOf(inWindow('deck', NAME_FIELD));

		for (const from of [x + 2, x + width / 2]) {
			await app.ui.drag({ x: from, y: y + height / 2 }, { x: 2, y: y + height / 2 });
			assert.deepEqual(await windowPlaces('deck', 'library'), before);
			assert.equal(await hasFocus(inWindow('deck', NAME_FIELD)), true);
		}
		await app.ui.press(KEYS.escape);
		await waitUntil('the focus on the title', () => hasFocus(inWindow('deck', TITLE)));
	});

	it('opens the field with a double click too, and Escape keeps the name', async () => {
		await app.ui.doubleClick(await middleOf(inWindow('deck', TITLE)));
		await waitUntil('the field', () => hasFocus(inWindow('deck', NAME_FIELD)));
		await app.ui.typeInFocused('Nope');

		await app.ui.press(KEYS.escape);

		await waitUntil('the focus on the title', () => hasFocus(inWindow('deck', TITLE)));
		assert.equal(await windowTitle('deck'), 'Deck: Studio 1');
	});

	it('keeps a long name on one line in the close question, left of its X, with nothing else moving', async () => {
		const name = 'W'.repeat(100);
		const longTitle = `Deck: ${name}`;
		const dialog = dialogsOf('deck');
		const partsOfQuestion = async () => {
			await app.ui.click(inWindow('deck', 'button[title="Close window"]'));
			await waitUntil('the question', () => isThere(`${dialog} button`));
			await dialogsArePlaced(app.ui);
			return placesOf(dialog, `${dialog} button[title="Close"]`, `${dialog} p`);
		};
		const leaveQuestion = async () => {
			await app.ui.press(KEYS.escape);
			await waitUntil('no question', async () => !(await isThere(dialog)));
			await app.ui.click(inWindow('deck', TITLE));
		};
		const withShortName = await partsOfQuestion();
		await leaveQuestion();

		await app.ui.press(KEYS.enter);
		await waitUntil('the field', () => hasFocus(inWindow('deck', NAME_FIELD)));
		await app.ui.typeInFocused(name);
		await app.ui.press(KEYS.enter);
		await waitUntil('the name', async () => (await windowTitle('deck')) === longTitle);
		const withLongName = await partsOfQuestion();

		const shown = await run<{ lines: number; right: number; cutOff: string; tooltip: string }>(
			`const dialog = document.querySelector(arguments[0]);
			const text = [...dialog.querySelectorAll('span')]
				.find((span) => span.textContent.trim() === arguments[1]);
			const range = document.createRange();
			range.selectNodeContents(text);
			let { right } = range.getBoundingClientRect();
			for (let box = text; box !== dialog; box = box.parentElement) {
				if (getComputedStyle(box).overflowX === 'visible') continue;
				right = Math.min(right, box.getBoundingClientRect().right);
			}
			return {
				lines: new Set([...range.getClientRects()].map((line) => line.top)).size,
				right,
				cutOff: getComputedStyle(text).textOverflow,
				tooltip: text.title
			};`,
			dialog,
			longTitle
		);
		await leaveQuestion();

		const [, closeButton] = withLongName;
		assert.ok(
			shown.right <= closeButton.x,
			`the name goes on to ${shown.right}, and the X starts at ${closeButton.x}`
		);
		assert.equal(shown.lines, 1);
		assert.equal(shown.cutOff, 'ellipsis');
		assert.equal(shown.tooltip, longTitle);
		assert.deepEqual(withLongName, withShortName);
	});

	it('gives a Deck a letter again when its name is cleared', async () => {
		await app.ui.press(KEYS.enter);
		await waitUntil('the field', () => hasFocus(inWindow('deck', NAME_FIELD)));
		await app.ui.press(KEYS.backspace);
		await app.ui.press(KEYS.enter);

		await waitUntil('the letter', async () => (await windowTitle('deck')) === 'Deck: A');
	});

	it('minimizes a Deck that plays to its title bar, where it plays on, and moves no other window', async () => {
		await app.inspect.call('drop_files', {
			paths: [path.join(dataDir, 'song.wav')],
			at: { ...(await middleOf(inWindow('deck', '[data-testid="deck-duration"]'))), shift: true }
		});
		await waitUntil('the deck to play', async () => (await deckState()).isPlaying === true);
		const others = await windowPlaces('library', 'gone');
		const [before] = await windowPlaces('deck');
		const module = inWindow('deck', '[data-deck-window]');
		const [modulePlace] = await placesOf(module);

		await app.ui.click(inWindow('deck', 'button[title="Minimize"]'));

		await waitUntil('Restore', () => isThere(inWindow('deck', 'button[title="Restore"]')));
		assert.deepEqual(await windowPlaces('deck'), [{ ...before, height: MINIMIZED_HEIGHT }]);
		assert.deepEqual(await windowPlaces('library', 'gone'), others);
		assert.deepEqual(await placesOf(module), [modulePlace]);

		const position = await positionOfDeck();
		await app.ui.press(KEYS.right);
		await sleep(NO_SEEK_WAIT_MS);
		const moved = (await positionOfDeck()) - position;
		assert.ok(moved > 0 && moved < KEY_SEEK_SECONDS, `the deck moved ${moved} s`);
	});

	it('moves as a title bar, is asked about like any window, and gets its size back', async () => {
		const from = await middleOf(inWindow('deck', TITLE));
		await app.ui.drag(from, { x: from.x + 40, y: from.y + 500 });
		const [{ x, y, height }] = await windowPlaces('deck');
		assert.equal(height, MINIMIZED_HEIGHT);
		assert.ok(y > DECK_PLACE.y + 400, `the window is at ${x}, ${y}`);
		assert.equal((await savedWindow('deck'))?.height, DECK_PLACE.height);

		await app.ui.click(inWindow('deck', 'button[title="Close window"]'));
		await waitUntil('the question', () => isThere(`${dialogsOf('deck')} button`));
		await dialogsArePlaced(app.ui);
		await app.ui.press(KEYS.escape);
		await waitUntil('no question', async () => !(await isThere(dialogsOf('deck'))));

		await app.ui.click(inWindow('deck', 'button[title="Restore"]'));
		await waitUntil('Minimize', () => isThere(inWindow('deck', 'button[title="Minimize"]')));
		assert.deepEqual(await windowPlaces('deck'), [{ x, y, width: 480, height: DECK_PLACE.height }]);
		assert.equal((await deckState()).isPlaying, true);
	});

	it('does the same for the placeholder of a module that is not installed, and keeps it all after a restart', async () => {
		await app.ui.doubleClick(await middleOf(inWindow('gone', TITLE)));
		await waitUntil('the field', () => hasFocus(inWindow('gone', NAME_FIELD)));
		await app.ui.typeInFocused('Clock');
		await app.ui.press(KEYS.enter);
		await waitUntil('the name', async () => (await windowTitle('gone')) === `${GONE}: Clock`);
		await app.ui.click(inWindow('gone', 'button[title="Minimize"]'));
		await waitUntil('Restore', () => isThere(inWindow('gone', 'button[title="Restore"]')));
		const before = await windowPlaces('deck', 'library', 'gone');
		assert.equal(before[2].height, MINIMIZED_HEIGHT);

		await sleep(LAYOUT_SAVED_MS);
		await app.stop();
		await start();
		await windowsShow();

		assert.equal(await windowTitle('gone'), `${GONE}: Clock`);
		assert.deepEqual(await windowPlaces('deck', 'library', 'gone'), before);
		await app.ui.click(inWindow('gone', 'button[title="Restore"]'));
		await waitUntil('its size', async () => (await windowPlaces('gone'))[0].height === 200);
	});

	it('shows the text cursor over a title, and the drag cursor beside it and in a drag', async () => {
		const title = inWindow('library', TITLE);
		const [bar] = await placesOf(title);
		const text = await run<Place>(
			`const range = document.createRange();
			range.selectNodeContents(document.querySelector(arguments[0]));
			const { x, y, width, height } = range.getBoundingClientRect();
			return { x, y, width, height };`,
			`${title} [data-title-text]`
		);
		const onText = { x: text.x + text.width / 2, y: text.y + text.height / 2 };
		const besideText = { x: bar.x + bar.width - 8, y: onText.y };
		const cursorAt = ({ x, y }: { x: number; y: number }) =>
			run<string>(
				'return getComputedStyle(document.elementFromPoint(arguments[0], arguments[1])).cursor;',
				x,
				y
			);
		await run(
			`window.addEventListener(
				'pointermove',
				(event) => (window.pointerAt = { x: event.clientX, y: event.clientY }),
				true
			);
			return null;`
		);
		/**
		 * The page also gets moves to where the mouse of the display is: when the hint of the title
		 * opens there, and when an app of another test file opens or closes its window. The pointer is
		 * then put back, by way of another place: the driver sends no move to where it last put it.
		 */
		const cursorWithPointerAt = ({ x, y }: { x: number; y: number }) =>
			waitUntil(`the pointer at ${x}, ${y}`, async () => {
				await app.ui.movePointer({ x: 0, y: 0 }, 0);
				await app.ui.movePointer({ x, y }, 0);
				return run<string | null>(
					`const [x, y] = arguments;
					if (window.pointerAt.x !== x || window.pointerAt.y !== y) return null;
					return getComputedStyle(document.elementFromPoint(x, y)).cursor;`,
					Math.round(x),
					Math.round(y)
				);
			});

		assert.equal(await cursorWithPointerAt(onText), 'text');
		assert.equal(await cursorWithPointerAt(besideText), 'move');

		const [before] = await windowPlaces('library');
		// A whole step of the grid, so the title text ends up under the pointer again.
		const to = { x: onText.x, y: onText.y + 96 };
		await app.ui.drag(onText, to, { hold: true });
		const isOnText = await run<boolean>(
			'return document.elementFromPoint(arguments[0], arguments[1]).matches("span");',
			to.x,
			to.y
		);
		const whileDragging = await cursorAt(to);
		await app.ui.release();

		assert.equal((await windowPlaces('library'))[0].y, before.y + 96);
		assert.equal(isOnText, true);
		assert.equal(whileDragging, 'move');

		// Under its question the window can't be renamed.
		await app.ui.click(inWindow('library', 'button[title="Close window"]'));
		await waitUntil('the question', () => isThere(`${dialogsOf('library')} button`));
		await dialogsArePlaced(app.ui);
		assert.equal(await cursorWithPointerAt(to), 'auto');
		await app.ui.press(KEYS.escape);
	});
});
