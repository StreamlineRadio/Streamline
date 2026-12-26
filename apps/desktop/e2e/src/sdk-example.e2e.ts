import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { COMPILE_TIMEOUT_MS } from './load-module.ts';
import { packExample } from './module-package.ts';
import { silentWav } from './silent-wav.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
const EXAMPLE = 'com.example.hello-window';
/** The example without its Dutch texts. */
const ENGLISH_EXAMPLE = 'com.example.english-window';
const DECK = 'streamline.deck';
const DECK_INTERFACE = 'streamline:deck@1';
/** What the example and its components show, all in Dutch. */
const PLAY = 'button[title="Afspelen"]';
const PAUSE = 'button[title="Pauzeren"]';
const JUMP = 'button[title="Ga naar een positie"]';
const DIALOG = '[role="dialog"]';
/** `--color-primary-100` and `-800` of the app. */
const LIGHT = 'rgb(225, 235, 239)';
const DARK = 'rgb(40, 65, 76)';

const moduleWindow = (
	id: string,
	moduleId: string,
	{ x, y }: { x: number; y: number },
	zIndex: number
) => ({
	id,
	moduleId,
	title: '',
	x,
	y,
	width: 420,
	height: 300,
	zIndex,
	minimized: false,
	settingsJson: '{}'
});

interface StoreEntry {
	instance: string;
	interface: string;
	state: Record<string, unknown>;
}

/** In Dutch, so a text of the example or of a component that is in English fails. */
describe('the example of the SDK for UIs', () => {
	let dataDir: string;
	let app: RunningApp;
	/** The middle of the Deck window. */
	let deckPlace: { x: number; y: number };

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);

	/** Does something in the page of a frame, and goes back to that of the window, also when it fails. */
	const inFrame = async (selector: string, action: () => Promise<void>) => {
		await app.ui.switchToFrame(selector);
		try {
			await action();
		} finally {
			await app.ui.switchToFrame(null);
		}
	};

	const deckState = async () => {
		const entries = await app.inspect.call<StoreEntry[]>('store_dump');
		return entries.find((entry) => entry.interface === DECK_INTERFACE)?.state ?? {};
	};
	const dropSong = () =>
		app.inspect.call('drop_files', {
			paths: [path.join(dataDir, 'song.wav')],
			at: { ...deckPlace, shift: false }
		});
	const shownSong = () =>
		run<string>(`return document.querySelector('li span').textContent.trim();`);
	const pageShows = (selector: string) =>
		waitUntil(selector, () =>
			run<boolean>('return document.querySelector(arguments[0]) !== null;', selector)
		);
	const pageHasNo = (selector: string) =>
		waitUntil(`no ${selector}`, () =>
			run<boolean>('return document.querySelector(arguments[0]) === null;', selector)
		);

	/** What a button looks like, with the height of its icon in the size of its font. */
	const lookOf = (selector: string) =>
		run<Record<string, string | number>>(
			`const button = document.querySelector(arguments[0]);
			const { color, backgroundColor, borderColor, borderWidth, borderRadius, display, fontSize } =
				getComputedStyle(button);
			const icon = button.querySelector('svg').getBoundingClientRect().height / parseFloat(fontSize);
			return { color, backgroundColor, borderColor, borderWidth, borderRadius, display, icon };`,
			selector
		);

	before(
		async () => {
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			await writeFile(path.join(dataDir, 'song.wav'), silentWav(60));
			const packageFile = path.join(dataDir, 'hello-window.slplugin');
			await writeFile(packageFile, packExample('hello-window'));
			const englishPackageFile = path.join(dataDir, 'english-window.slplugin');
			await writeFile(
				englishPackageFile,
				packExample('hello-window', { moduleId: ENGLISH_EXAMPLE, without: 'ui/messages/nl.json' })
			);
			app = await startApp({
				dataDir,
				environment: {
					STREAMLINE_AUDIO_BACKEND: 'null',
					LANGUAGE: 'nl',
					LC_ALL: 'nl_NL.UTF-8'
				}
			});
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).length > 0,
				SHELL_TIMEOUT_MS
			);
			await app.inspect.call('load_module', { path: packageFile });
			await app.inspect.call('load_module', { path: englishPackageFile });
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
							moduleWindow('deck-1', DECK, { x: 16, y: 16 }, 1),
							moduleWindow('hello-1', EXAMPLE, { x: 450, y: 16 }, 2),
							moduleWindow('hello-2', EXAMPLE, { x: 884, y: 16 }, 3),
							moduleWindow('english-1', ENGLISH_EXAMPLE, { x: 16, y: 330 }, 4)
						]
					}
				}
			});
			await app.ui.reload();
			await waitUntil(
				'the frames',
				() => run<boolean>(`return document.querySelectorAll('iframe').length === 3;`),
				COMPILE_TIMEOUT_MS
			);
			deckPlace = await run(
				`const { x, y, width, height } = document
					.querySelector('[data-window-id="deck-1"] [data-testid="deck-duration"]')
					.getBoundingClientRect();
				return { x: x + width / 2, y: y + height / 2 };`
			);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	/** Everything in the page of the example, which the driver is in for as long as these run. */
	const testsInItsPage = () => {
		it('says that the deck is empty, in the language of the app', async () => {
			await app.inspect.call('rpc', { command: 'deck_eject', args: { deckId: 'deck-1' } });
			await waitUntil('the text', async () => (await shownSong()) === 'Lege deck');
			assert.equal(await run('return document.querySelector(arguments[0]).disabled;', PLAY), true);
		});

		it('follows the deck and controls it', async () => {
			await dropSong();
			await waitUntil('the song', async () => (await shownSong()) === 'song');

			await app.ui.click(PLAY);
			await pageShows(PAUSE);
			assert.equal((await deckState()).isPlaying, true);

			await app.ui.click(PAUSE);
			await pageShows(PLAY);
			assert.equal((await deckState()).isPlaying, false);
		});

		it('has a dialog of the app, which sends what the user fills in', async () => {
			await app.ui.click(JUMP);
			await pageShows(DIALOG);
			const fieldInFocus = `return document.activeElement.closest('label')?.textContent.trim();`;
			assert.match(await run(fieldInFocus), /^Positie\b/);
			await pageShows(`${DIALOG} button[title="Sluiten"]`);

			await run('document.activeElement.select(); return null;');
			await app.ui.type(`${DIALOG} input`, '42');
			await app.ui.click(`${DIALOG} button:not([title])`);

			await pageHasNo(DIALOG);
			await waitUntil('the deck at 42 seconds', async () => (await deckState()).position === 42);
		});

		it('closes the dialog with Escape', async () => {
			await app.ui.click(JUMP);
			await pageShows(DIALOG);
			await app.ui.press(KEYS.escape);
			await pageHasNo(DIALOG);
		});
	};

	describe('docked', () => {
		const FRAME = '[data-window-id="hello-1"] iframe';

		describe('in its page', () => {
			before(async () => {
				await app.ui.switchToFrame(FRAME);
				await pageShows(PLAY);
			});
			after(async () => {
				await app.ui.switchToFrame(null);
				// Off the buttons, because one under the mouse has other colours. It has to be a place in the
				// frame. A click of WebDriver has no move before it, so the page in there wouldn't hear that
				// the mouse left. At its next layout, WebKit then puts the mouse back on the button.
				const middle = await run<{ x: number; y: number }>(
					`const { x, y, width, height } = document
						.querySelector(arguments[0])
						.getBoundingClientRect();
					return { x: x + width / 2, y: y + height / 2 };`,
					FRAME
				);
				await app.ui.movePointer(middle);
			});

			testsInItsPage();
		});

		it('looks like the same component in the deck of the app', async () => {
			const inTheApp = await lookOf('[data-window-id="deck-1"] button[title="Stoppen"]');
			await inFrame(FRAME, async () => {
				await waitUntil(
					'the end of its hover colours',
					async () => (await lookOf(JUMP)).backgroundColor === DARK
				);
				const inThePlugin = await lookOf(JUMP);
				assert.deepEqual(inThePlugin, inTheApp);
				assert.equal(inThePlugin.icon, 1);
			});
		});

		it('is in English as a whole without texts in the language of the app', async () => {
			await inFrame('[data-window-id="english-1"] iframe', async () => {
				await app.ui.click('button[title="Go to a position"]');
				await pageShows(DIALOG);
				const close = `return document.querySelector('[role="dialog"] button[title]').title;`;
				assert.equal(await run(close), 'Close');
				await app.ui.press(KEYS.escape);
				await pageHasNo(DIALOG);
			});
		});

		it('gets the colours of another theme', async () => {
			const changeTheme = (value: string) =>
				run(
					`document.documentElement.style.setProperty('--color-primary-800', arguments[0]);
					return null;`,
					value
				);
			await changeTheme('rgb(250, 240, 230)');
			await inFrame(FRAME, async () => {
				await waitUntil(
					'the new colour',
					async () => (await lookOf(JUMP)).backgroundColor === 'rgb(250, 240, 230)'
				);
				assert.equal(await run('return getComputedStyle(document.body).color;'), LIGHT);
			});
			await changeTheme('');
		});

		it('says so in its own window when the deck refuses a command', async () => {
			await inFrame(FRAME, async () => {
				await app.ui.click(JUMP);
				await pageShows(DIALOG);
				// More than a number can be, which goes to the deck as no number at all. In one go: when the
				// window of another test takes the focus halfway, the field makes a shorter number of it.
				await run(
					`const input = document.querySelector(arguments[0]);
					input.value = '9'.repeat(400);
					input.dispatchEvent(new InputEvent('input', { bubbles: true }));
					return null;`,
					`${DIALOG} input`
				);
				await app.ui.click(`${DIALOG} button:not([title])`);
			});

			await waitUntil('the message', () =>
				run<boolean>(
					`const message = document.querySelector('[data-window-id="hello-1"] [data-toast-id]');
					return message.textContent.trim().startsWith('De deck kan dat nu niet.');`
				)
			);
		});
	});

	it('asks in a dialog of the app before it takes a song out', async () => {
		const pressEject = () =>
			inFrame('[data-window-id="hello-1"] iframe', () =>
				app.ui.click('button[title="Haal het liedje eruit"]')
			);
		await dropSong();
		await waitUntil('the song in the deck', async () => Boolean((await deckState()).currentSong));

		await pressEject();
		await pageShows(DIALOG);
		const shown = await run<string>(
			`return document.querySelector('[role="dialog"]').textContent;`
		);
		assert.match(shown, /Hello window\u2069: Haal het liedje eruit/);
		assert.match(shown, /"song" uit de deck halen\?/);
		await app.ui.press(KEYS.escape);
		await pageHasNo(DIALOG);
		assert.ok((await deckState()).currentSong);

		await pressEject();
		await pageShows(DIALOG);
		await app.ui.click(`${DIALOG} button[title="Haal het liedje eruit"]`);
		await pageHasNo(DIALOG);
		await waitUntil('an empty deck', async () => !(await deckState()).currentSong);
	});

	describe('popped out', () => {
		let mainWindow: string;

		before(async () => {
			[mainWindow] = await app.ui.windows();
			await app.inspect.call('pop_out_module', { instanceId: 'hello-2', moduleId: EXAMPLE });
			const ownWindow = await waitUntil('its window', async () =>
				(await app.ui.windows()).find((handle) => handle !== mainWindow)
			);
			await app.ui.switchToWindow(ownWindow);
			await pageShows('iframe');
			await app.ui.switchToFrame('iframe');
			await pageShows(PLAY);
		});
		after(() => app.ui.switchToWindow(mainWindow));

		testsInItsPage();

		it('scrolls to the field of its dialog in a tiny window, with the X and the button in view', async () => {
			const [width, height] = [200, 150];
			await app.ui.resizeWindow(width, height);
			await waitUntil('its size', () =>
				run<boolean>(
					'return innerWidth === arguments[0] && innerHeight === arguments[1];',
					width,
					height
				)
			);
			await app.ui.click(JUMP);
			await pageShows(DIALOG);

			const outOfView = await run<object[]>(
				`document.querySelector('[role="dialog"] input').scrollIntoView({ block: 'nearest' });
				return ['button[title]', 'input', 'button:not([title])'].flatMap((selector) => {
					const control = document.querySelector('[role="dialog"] ' + selector);
					const { left, top, right, bottom } = control.getBoundingClientRect();
					const isInView = left >= 0 && top >= 0 && right <= innerWidth && bottom <= innerHeight &&
						[top + 1, bottom - 1].every((y) =>
							control.contains(document.elementFromPoint((left + right) / 2, y))
						);
					return isInView ? [] : [{ selector, left, top, right, bottom }];
				});`
			);
			assert.deepEqual(outOfView, []);
		});
	});
});
