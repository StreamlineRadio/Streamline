import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { moduleScript, packModule } from './module-package.ts';
import { silentWav } from './silent-wav.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
const SONG_SECONDS = 5;
const ENVIRONMENT = { STREAMLINE_AUDIO_BACKEND: 'null' };
const ALL_MEDIA = 'all-media';
const SONG_NAMES = ['Alpha', 'Bravo', 'Charlie'];

const moduleWindow = (
	id: string,
	moduleId: string,
	x: number,
	y: number,
	height: number,
	zIndex: number
) => ({
	id,
	moduleId,
	title: id,
	x,
	y,
	width: 380,
	height,
	zIndex,
	minimized: false,
	settingsJson: '{}'
});

const LIBRARY = '[data-window-id="library-a"]';
const SONGS = `${LIBRARY} ul[aria-label="Songs"] li`;
const SELECTED = `${SONGS} button[aria-pressed="true"]`;
const SEARCH = `${LIBRARY} input[type="search"]`;
const DECK_TITLE = '[data-testid="deck-title"]';
const DECK_MESSAGE = '[data-window-id="deck-a"] [role="alert"]';
const DECK_ERROR = `${DECK_MESSAGE} .select-text`;
const ENCODERS = '[data-window-id="streamline.encoders-a"]';
const PLUGIN = 'com.example.queue';

describe('selecting text in the app', () => {
	let app: RunningApp;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);

	/** What the page has selected, as the user would copy it. */
	const selectedText = () => run<string>('return String(window.getSelection());');

	const clearSelection = () => run(`window.getSelection().removeAllRanges(); return null;`);

	const middleOf = (selector: string) =>
		run<{ x: number; y: number }>(
			`const { x, y, width, height } = document.querySelector(arguments[0]).getBoundingClientRect();
			return { x: x + width / 2, y: y + height / 2 };`,
			selector
		);

	/** The middle of the text itself, which for a block is not the middle of its box. */
	const middleOfText = (selector: string) =>
		run<{ x: number; y: number }>(
			`const range = document.createRange();
			range.selectNodeContents(document.querySelector(arguments[0]));
			const { x, y, width, height } = range.getBoundingClientRect();
			return { x: x + width / 2, y: y + height / 2 };`,
			selector
		);

	const textOf = (selector: string) =>
		run<string>(`return document.querySelector(arguments[0])?.textContent.trim() ?? '';`, selector);

	const texts = (selector: string) =>
		run<string[]>(
			`return [...document.querySelectorAll(arguments[0])].map((element) => element.textContent.trim());`,
			selector
		);

	/** The text of an empty window, which nothing in it handles: a click on it only has the page's own say. */
	const emptyEncoders = `${ENCODERS} li span:first-of-type`;

	const pressSelectAll = () => app.ui.press(KEYS.ctrl, 'a');

	/** Has the deck refuse a file, and waits until it says why. It keeps the song it has. */
	const failToLoad = async () => {
		const empty = path.join(app.dataDir, 'empty.mp3');
		await writeFile(empty, '');
		await app.inspect.call('drop_files', { paths: [empty] });
		await app.inspect.call('rpc', {
			command: 'deck_load_file',
			args: { deckId: 'deck-a', path: empty, playNow: false }
		});
		await waitUntil('the failure in the deck', async () =>
			(await textOf(DECK_ERROR)).includes('empty.mp3')
		);
	};

	/** Pointer events that the page dispatches itself, the way library.e2e.ts drags a song. */
	const pointer = (...events: { type: string; x: number; y: number }[]) =>
		run(
			`for (const { type, x, y } of arguments[0]) {
				const target = document.elementFromPoint(x, y) ?? document;
				target.dispatchEvent(new PointerEvent(type, {
					bubbles: true, cancelable: true, composed: true, view: window,
					pointerId: 7, pointerType: 'mouse', isPrimary: true,
					button: 0, buttons: type === 'pointerup' ? 0 : 1, clientX: x, clientY: y
				}));
			}
			return null;`,
			events
		);

	before(
		async () => {
			app = await startApp({ environment: ENVIRONMENT });
			await waitUntil(
				'the heading',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			const plugin = path.join(app.dataDir, 'plugin.slplugin');
			await writeFile(plugin, packModule(PLUGIN, { 'index.js': moduleScript('queue') }));
			await app.inspect.call('load_module', { path: plugin });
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
							moduleWindow('library-a', 'streamline.library', 20, 20, 420, 1),
							moduleWindow('deck-a', 'streamline.deck', 420, 20, 200, 2),
							moduleWindow('streamline.encoders-a', 'streamline.encoders', 420, 240, 200, 3),
							moduleWindow('plugin-a', PLUGIN, 820, 20, 200, 4)
						]
					}
				}
			});
			// A window that comes back to its place could snap to another one.
			await app.inspect.call('rpc', {
				command: 'settings_set',
				args: { key: 'ui.snapWindows', value: false }
			});
			await app.ui.reload();
			await ignoreFocusLossOfTheSystem(app);
			await waitUntil('the library window', () =>
				run<boolean>(`return document.querySelector(arguments[0]) !== null;`, LIBRARY)
			);

			const songs = SONG_NAMES.map((name) => path.join(app.dataDir, `${name}.wav`));
			for (const song of songs) await writeFile(song, silentWav(SONG_SECONDS));
			await app.inspect.call('drop_files', { paths: songs });
			await app.inspect.call('rpc', {
				command: 'library_add',
				args: {
					request: {
						paths: songs,
						folderId: ALL_MEDIA,
						beforeEntryId: null,
						keepSubfolders: false,
						choices: []
					}
				}
			});
			await waitUntil('the songs in the library', async () => (await texts(SONGS)).length === 3);

			// The deck shows the song it keeps and, over it, why the next one did not load.
			await app.inspect.call('rpc', {
				command: 'deck_load_file',
				args: { deckId: 'deck-a', path: songs[0], playNow: false }
			});
			await waitUntil('the song in the deck', async () => (await textOf(DECK_TITLE)) === 'Alpha');
			await failToLoad();
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
	});

	it('selects no text with Ctrl+A, also with a song title and an error on screen that can be selected', async () => {
		await clearSelection();
		await run(`document.activeElement?.blur(); return null;`);

		await pressSelectAll();

		assert.equal(await selectedText(), '');
	});

	it('selects the songs and no text with Ctrl+A in the Library', async () => {
		await clearSelection();
		await app.ui.click(`${SONGS}:first-child button`);
		await waitUntil(
			'the first song to be selected',
			async () => (await texts(SELECTED)).length === 1
		);

		await pressSelectAll();

		await waitUntil('every song to be selected', async () => (await texts(SELECTED)).length === 3);
		assert.equal(await selectedText(), '');
	});

	it('selects no text with Ctrl+A while the focus is in another window', async () => {
		await clearSelection();
		await app.ui.click(emptyEncoders);

		await pressSelectAll();

		assert.equal(await selectedText(), '');
	});

	it('selects no text with Ctrl+A while songs are dragged, and leaves the songs selected as they are', async () => {
		await clearSelection();
		await app.ui.click(`${SONGS}:nth-child(2) button`);
		await waitUntil('the second song to be selected', async () => {
			const selected = await texts(SELECTED);
			return selected.length === 1 && selected[0].startsWith('Bravo');
		});
		const from = await middleOf(`${SONGS}:nth-child(2) button`);
		const to = await middleOf(`${SONGS}:nth-child(3) button`);
		// A mouse move of the display would take the drag along, as in library.e2e.ts.
		await run(
			`window.dropSystemMove = (event) => {
				if (event.isTrusted) event.stopImmediatePropagation();
			};
			window.addEventListener('pointermove', window.dropSystemMove, true);
			return null;`
		);
		await pointer({ type: 'pointerdown', ...from });
		for (let step = 1; step <= 5; step++) {
			await pointer({
				type: 'pointermove',
				x: from.x + ((to.x - from.x) * step) / 5,
				y: from.y + ((to.y - from.y) * step) / 5
			});
		}

		await pressSelectAll();

		assert.equal(await selectedText(), '');
		assert.equal((await texts(SELECTED)).length, 1);
		await pointer({ type: 'pointerup', ...from });
		await run(
			`window.removeEventListener('pointermove', window.dropSystemMove, true);
			return null;`
		);
	});

	it('still selects the text of a field with Ctrl+A, and only that', async () => {
		await clearSelection();
		await app.ui.type(SEARCH, 'abc');

		await pressSelectAll();

		const field = await run<{ start: number; end: number; text: string }>(
			`const input = document.querySelector(arguments[0]);
			return { start: input.selectionStart, end: input.selectionEnd, text: String(window.getSelection()) };`,
			SEARCH
		);
		assert.equal(field.start, 0);
		assert.equal(field.end, 3);
		assert.ok(['', 'abc'].includes(field.text), `the page selected ${JSON.stringify(field.text)}`);
		await run(
			`const input = document.querySelector(arguments[0]);
			input.value = '';
			input.dispatchEvent(new Event('input', { bubbles: true }));
			input.blur();
			return null;`,
			SEARCH
		);
	});

	it('selects no text when the mouse is dragged over it', async () => {
		await clearSelection();
		const library = await run<{ x: number; y: number; width: number; height: number }>(
			`const { x, y, width, height } = document.querySelector(arguments[0] + ' [data-library-status]').getBoundingClientRect();
			return { x, y, width, height };`,
			LIBRARY
		);
		const y = library.y + library.height / 2;

		await app.ui.drag({ x: library.x + 2, y }, { x: library.x + library.width - 2, y });

		assert.equal(await selectedText(), '');
	});

	it('selects no text on a double click or a triple click', async () => {
		const at = await middleOf(emptyEncoders);
		await clearSelection();

		await app.ui.doubleClick(at);
		assert.equal(await selectedText(), '');

		await clearSelection();
		await app.ui.tripleClick(at);
		assert.equal(await selectedText(), '');
	});

	it('selects the title of the song in the deck with a double click', async () => {
		// The message lies over the title while it is open.
		await run(
			`document.querySelector(arguments[0] + ' [data-toast-dismiss]')?.click(); return null;`,
			DECK_MESSAGE
		);
		await waitUntil('the message to close', async () => (await texts(DECK_MESSAGE)).length === 0);
		await clearSelection();

		await app.ui.doubleClick(await middleOfText(DECK_TITLE));

		await waitUntil('the title to be selected', async () => (await selectedText()) === 'Alpha');
	});

	const windowRect = (windowId: string) =>
		run<{ x: number; y: number; right: number; bottom: number }>(
			`const { x, y, right, bottom } = document
				.querySelector('[data-window-id="' + arguments[0] + '"]').getBoundingClientRect();
			return { x, y, right, bottom };`,
			windowId
		);

	it('selects no text when the corner of a deck goes over its title and back, and can right after', async () => {
		await clearSelection();
		const deck = await windowRect('deck-a');
		const corner = { x: deck.right - 3, y: deck.bottom - 3 };

		await app.ui.drag(corner, await middleOfText(DECK_TITLE), { hold: true });
		assert.ok((await windowRect('deck-a')).right < deck.right);
		assert.equal(await selectedText(), '');
		await app.ui.movePointer(corner);
		await app.ui.release();
		assert.deepEqual(await windowRect('deck-a'), deck);
		assert.equal(await selectedText(), '');

		await app.ui.doubleClick(await middleOfText(DECK_TITLE));
		await waitUntil('the title to be selected', async () => (await selectedText()) === 'Alpha');
	});

	for (const windowId of ['deck-a', 'streamline.encoders-a', 'plugin-a']) {
		it(`keeps the text that is selected when ${windowId} is moved and resized`, async () => {
			await clearSelection();
			await app.ui.doubleClick(await middleOfText(DECK_TITLE));
			await waitUntil('the title to be selected', async () => (await selectedText()) === 'Alpha');
			const { x, y, right, bottom } = await windowRect(windowId);

			for (const held of [
				{ x: x + 60, y: y + 16 },
				// Further in, a press can be on the scrollbar of the window.
				{ x: right - 1, y: y + 100 },
				{ x: x + 3, y: bottom - 3 }
			]) {
				await app.ui.drag(held, { x: held.x + 40, y: held.y + 30 }, { hold: true });
				assert.notDeepEqual(
					await windowRect(windowId),
					{ x, y, right, bottom },
					`held at ${JSON.stringify(held)}`
				);
				await app.ui.movePointer(held);
				await app.ui.release();
				assert.deepEqual(await windowRect(windowId), { x, y, right, bottom });
				assert.equal(await selectedText(), 'Alpha');
			}
		});
	}

	it('selects the text of an error with the mouse, and only that text', async () => {
		await failToLoad();
		await clearSelection();
		const errorText = await textOf(DECK_ERROR);

		await app.ui.tripleClick(await middleOf(DECK_ERROR));

		await waitUntil(
			'the error to be selected',
			async () => (await selectedText()).trim() === errorText
		);
	});
});
