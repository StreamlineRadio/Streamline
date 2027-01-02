import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, afterEach, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { dialogsArePlaced, dialogsOf } from './dialogs.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { loadPackage } from './load-module.ts';
import { moduleScript, packBackgroundModule, packModule } from './module-package.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
/** Without a press of the mouse, a window opens no other dialog for so long. */
const PAUSE_AFTER_CLOSE_MS = 2000;
const DIALOG_TIMEOUT_MS = 10_000;
const NORMAL_WINDOW = { width: 1280, height: 800 };
const SMALL_WINDOW = { width: 320, height: 240 };
const SONGS = 'test.songs';
const HOSTILE = 'com.example.hostile-dialogs';

const WINDOW_A = '[data-window-id="songs-a"]';
const PAGE_A = `${WINDOW_A} iframe`;
const DIALOG = '[role="dialog"]';
const PAGE = `${DIALOG} iframe`;
const CLOSE = `${DIALOG} button[title="Close"]`;

interface Rect {
	x: number;
	y: number;
	width: number;
	height: number;
}

const moduleWindow = (id: string, moduleId: string, x: number, y: number) => ({
	id,
	moduleId,
	title: '',
	x,
	y,
	width: 400,
	height: 240,
	zIndex: 1,
	minimized: false,
	settingsJson: '{}'
});

describe('the dialogs that a module opens, in the real app', () => {
	let dataDir: string;
	let app: RunningApp;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);
	const rpc = <T>(command: string, args: object = {}) =>
		app.inspect.call<T>('rpc', { command, args });
	const isThere = (selector: string) =>
		run<boolean>(`return Boolean(document.querySelector(arguments[0]));`, selector);
	const placeOf = (selector: string) =>
		run<Rect>(
			`const { x, y, width, height } = document.querySelector(arguments[0]).getBoundingClientRect();
			return { x, y, width, height };`,
			selector
		);
	/** A real press of the mouse there, so whatever covers it gets it. */
	const press = async (selector: string) => {
		const { x, y, width, height } = await placeOf(selector);
		await app.ui.clickAt({ x: x + width / 2, y: y + height / 2 });
	};
	const pressButton = async (name: string) => {
		const { x, y, width, height } = await run<Rect>(
			`const button = [...document.querySelectorAll(arguments[0] + ' button')]
				.findLast((candidate) => candidate.textContent.trim() === arguments[1]);
			const { x, y, width, height } = button.getBoundingClientRect();
			return { x, y, width, height };`,
			DIALOG,
			name
		);
		await app.ui.clickAt({ x: x + width / 2, y: y + height / 2 });
	};
	/**
	 * Does something in the page of a frame, and goes back to that of the app, also when it fails.
	 * `switchToFrame` gives the frame the keyboard without a press, which no user can do. So the app
	 * gets it back when it had it.
	 */
	const inFrame = async <T>(selector: string, action: () => Promise<T>) => {
		const hadKeyboard = await run<boolean>(
			`return document.activeElement === document.querySelector(arguments[0]);`,
			selector
		);
		await app.ui.switchToFrame(selector);
		try {
			return await action();
		} finally {
			await app.ui.switchToFrame(null);
			if (!hadKeyboard) await run(`window.focus(); return null;`);
		}
	};
	/**
	 * A real press of the mouse in the page of a frame, from the page of the app. For a click in the
	 * frame itself, `switchToFrame` has to come first, and then the press doesn't take the focus from
	 * the rest of the app any more, as that of a user does.
	 */
	const pressInFrame = async (frame: string, selector: string) => {
		const { x, y, width, height } = await inFrame(frame, () => placeOf(selector));
		const page = await placeOf(frame);
		await app.ui.clickAt({ x: page.x + x + width / 2, y: page.y + y + height / 2 });
	};

	const showWindows = async () => {
		const instances = [
			moduleWindow('songs-a', SONGS, 10, 10),
			moduleWindow('songs-b', SONGS, 420, 10),
			moduleWindow('hostile', HOSTILE, 830, 10),
			{ ...moduleWindow('deck', 'streamline.deck', 10, 330), width: 420, height: 260 }
		];
		await rpc('layout_save', {
			layout: { id: 'e2e', name: 'E2E', isActive: true, createdAt: 0, updatedAt: 0, instances }
		});
		await reload();
	};
	const reload = async () => {
		await app.ui.reload();
		await ignoreFocusLossOfTheSystem(app);
		await waitUntil(
			'the pages of the modules',
			() =>
				run<boolean>(
					`return document.querySelectorAll('[data-window-id] iframe:not(.invisible)').length === 3;`
				),
			SHELL_TIMEOUT_MS
		);
	};

	const pressInWindow = (name: string) => pressInFrame(PAGE_A, `.${name}`);
	const answer = () => inFrame(PAGE_A, () => app.ui.text('output'));
	const waitForAnswer = (expected: string) =>
		waitUntil(`the answer ${expected}`, async () => (await answer()) === expected);
	const questionIsThere = async () => {
		await waitUntil('the question', () => isThere(`${DIALOG} p`));
		await dialogsArePlaced(app.ui);
	};
	const pageIsThere = async () => {
		await waitUntil('the page in the dialog', () => isThere(`${PAGE}:not(.invisible)`));
		await dialogsArePlaced(app.ui);
	};
	/**
	 * Whether a dialog opens within `forMs`, or is open already. The page watches for it, because one
	 * that closes at once can be gone before the next frame, and before the test looks again.
	 */
	const dialogOpens = (forMs: number) =>
		run<boolean>(
			`const [selector, forMs] = arguments;
			const isOpen = () => document.querySelector(selector) !== null;
			if (isOpen()) return true;
			return new Promise((resolve) => {
				const done = (opened) => {
					observer.disconnect();
					clearTimeout(timer);
					resolve(opened);
				};
				const observer = new MutationObserver(() => isOpen() && done(true));
				const timer = setTimeout(() => done(false), forMs);
				observer.observe(document.body, { childList: true, subtree: true });
			});`,
			DIALOG,
			forMs
		);
	/** Longer than a window waits with the next dialog, which it asks for all the time. */
	const noneOpensAnyMore = async () =>
		assert.equal(await dialogOpens(PAUSE_AFTER_CLOSE_MS + 1000), false);
	const dialogIsGone = () => waitUntil('the dialog to close', async () => !(await isThere(DIALOG)));
	const nameInPage = () =>
		inFrame(PAGE, () => run<string>(`return document.querySelector('input').value;`));
	const inFocus = () =>
		run<string>(
			`const { tagName, title, textContent, outerHTML } = document.activeElement;
			return tagName === 'IFRAME' ? title : textContent.trim() || title || outerHTML;`
		);
	const titleOf = () =>
		run<string>(
			`const dialog = document.querySelector(arguments[0]);
			const title = document.getElementById(dialog.getAttribute('aria-labelledby')).textContent;
			// The name of the module is isolated from the rest.
			return title.trim().replace(/[\\u2068\\u2069]/g, '');`,
			DIALOG
		);

	/**
	 * Every element of the app outside of its dialogs, with where it is. The status bar changes by
	 * itself, and `.contents` is what a dialog leaves in its window, without a size.
	 */
	const measureApp = () =>
		run<Record<string, Rect>>(
			`const found = {};
			const walk = (element, path) => {
				if (element.matches('[data-dialog-of], [data-dimmed]')) return;
				const { x, y, width, height } = element.getBoundingClientRect();
				found[element.tagName.toLowerCase() + ' ' + path.join('.')] = { x, y, width, height };
				if (element.matches('[data-slot="status-bar"]')) return;
				[...element.children]
					.filter((child) => !child.matches('.contents'))
					.forEach((child, index) => walk(child, [...path, index]));
			};
			walk(document.body, []);
			return found;`
		);
	const nothingMoved = async (before: Record<string, Rect>) => {
		const now = await measureApp();
		for (const [part, place] of Object.entries(before)) {
			assert.deepEqual(now[part], place, `${part} moved`);
		}
	};

	before(
		async () => {
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			app = await startApp({
				dataDir,
				environment: { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: 'en', LC_ALL: 'en_US.UTF-8' }
			});
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).length > 0,
				SHELL_TIMEOUT_MS
			);
			const songs = { 'index.js': moduleScript('asking'), 'dialog.js': moduleScript('renaming') };
			await loadPackage(app, SONGS, packBackgroundModule(SONGS, 'Song list', songs));
			const hostile = moduleScript('hostile-dialogs');
			await loadPackage(
				app,
				HOSTILE,
				packModule(HOSTILE, { 'index.js': hostile, 'dialog.js': hostile })
			);
			await showWindows();
		},
		{ timeout: 240_000 }
	);

	after(async () => {
		await app?.stop({ keepData: true });
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	afterEach(async () => {
		if (await isThere(DIALOG)) await reload();
	});

	it('ask a question over their own window, which only that one waits for', async () => {
		const before = await measureApp();
		await pressInWindow('delete');
		await questionIsThere();

		assert.equal(await titleOf(), 'Song list: Delete');
		assert.match(await app.ui.text(DIALOG), /Delete "Intro"\?/);
		assert.equal(await inFocus(), 'Keep');
		assert.equal(await isThere(dialogsOf('songs-a')), true);
		assert.deepEqual(
			await run<string[]>(
				`return [...document.querySelectorAll('[data-window-id]')]
					.filter((section) => section.querySelector('[inert]'))
					.map((section) => section.dataset.windowId);`
			),
			['songs-a']
		);
		await nothingMoved(before);

		await pressButton('Delete');
		await dialogIsGone();
		await waitForAnswer('true');
		await nothingMoved(before);
	});

	it('show the title of a song without the characters in it that nobody sees', async () => {
		const rename = (name: string) =>
			inFrame(PAGE_A, () =>
				run(`document.querySelector('p').textContent = arguments[0]; return null;`, name)
			);
		await rename('Take On\u200b Me\u202e');
		await pressInWindow('delete');
		await questionIsThere();

		const shown = await run<string>(
			`return document.querySelector(arguments[0]).textContent;`,
			`${DIALOG} p`
		);
		assert.equal(shown, 'Delete "Take On Me"?');

		await pressButton('Delete');
		await waitForAnswer('true');
		await rename('Intro');
	});

	it('take Enter, Escape and the X as no', async () => {
		for (const close of [
			() => app.ui.press(KEYS.enter),
			() => app.ui.press(KEYS.escape),
			() => press(CLOSE)
		]) {
			await pressInWindow('delete');
			await questionIsThere();
			await close();
			await dialogIsGone();
			await waitForAnswer('false');
		}
	});

	it('have a page of the module that gets the keyboard, and gives an answer', async () => {
		const before = await measureApp();
		await pressInWindow('rename');
		await pageIsThere();
		assert.equal(await titleOf(), 'Song list: Rename');
		const { width, height } = await placeOf(PAGE);
		assert.deepEqual({ width, height }, { width: 320, height: 120 });
		assert.equal(await nameInPage(), 'Intro');
		await nothingMoved(before);

		for (const key of 'Outro') await app.ui.press(key);
		await waitUntil('the name', async () => (await nameInPage()).endsWith('Outro'));
		await app.ui.press(KEYS.enter);

		await dialogIsGone();
		assert.match(await waitUntil('the answer', answer), /Outro"\}$/);
		await nothingMoved(before);
	});

	it('give the keyboard back to the window', async () => {
		await pressInWindow('delete');
		await questionIsThere();
		await app.ui.press(KEYS.escape);
		await dialogIsGone();
		assert.equal(await inFocus(), SONGS);

		await inFrame(PAGE_A, () => run(`document.querySelector('.rename').focus(); return null;`));
		await sleep(PAUSE_AFTER_CLOSE_MS);
		await app.ui.press(KEYS.enter);
		await pageIsThere();
		await app.ui.press(KEYS.escape);
		await dialogIsGone();
		assert.equal(await inFocus(), SONGS);
	});

	it('ask before they close on something that is not saved', async () => {
		await pressInWindow('rename');
		await pageIsThere();
		await pressInFrame(PAGE, 'input');
		await inFrame(PAGE, () => app.ui.typeOver('Outro'));

		await app.ui.press(KEYS.escape);
		await waitUntil('the question', async () => (await inFocus()) === 'Keep editing');
		await dialogsArePlaced(app.ui);
		await pressButton('Keep editing');
		assert.equal(await nameInPage(), 'Outro');
		await press(CLOSE);
		await waitUntil('the question', async () => (await inFocus()) === 'Keep editing');
		await dialogsArePlaced(app.ui);
		await pressButton('Close anyway');

		await dialogIsGone();
		await waitForAnswer('nothing');
		assert.equal(await inFocus(), SONGS);
	});

	it('are open one at a time for a window', async () => {
		await pressInWindow('both');
		await pageIsThere();
		await waitForAnswer('busy');
		assert.equal(
			await run<number>(`return document.querySelectorAll(arguments[0]).length;`, DIALOG),
			1
		);
	});

	it('follow each other when the user answers', async () => {
		await pressInWindow('chain');
		await pageIsThere();
		await sleep(1000);
		await app.ui.press(KEYS.enter);
		await questionIsThere();
		await pressButton('Delete');
		await waitForAnswer('{"name":"Intro"}, true');
	});

	it('leave the keyboard with the app when a page comes right after a question', async () => {
		await pressInWindow('next');
		await questionIsThere();
		await pressButton('Delete');
		await pageIsThere();
		const role = () => run<string>(`return document.activeElement.getAttribute('role');`);
		assert.equal(await role(), 'group');

		await app.ui.press(KEYS.enter);
		assert.equal(await role(), 'group');
		await app.ui.press(KEYS.escape);

		await dialogIsGone();
		await waitForAnswer('true, nothing');
	});

	it('do not open while the user works in another window', async () => {
		await pressInWindow('later');
		await press('[data-window-id="deck"] [data-drag-handle]');
		// A look at the answer gives the focus back to its window, so it comes after the module has asked.
		await noneOpensAnyMore();
		await waitForAnswer('denied');
	});

	it('open again once the user is back from another window', async () => {
		await press('[data-window-id="deck"] [data-drag-handle]');
		assert.equal(await isThere('[data-window-id="deck"][data-in-focus]'), true);

		await pressInWindow('delete');

		await questionIsThere();
		await pressButton('Delete');
		await waitForAnswer('true');
	});

	it('go when the module crashes', async () => {
		await pressInWindow('rename');
		await pageIsThere();

		await assert.rejects(
			rpc('module_rpc', {
				windowId: 'songs-a',
				instanceId: 'songs-a',
				interface: 'test:background@1',
				method: 'act',
				payload: { what: 'panic', text: '' }
			})
		);

		await dialogIsGone();
		await rpc('module_load_again', { windowId: 'songs-a' });
		await waitUntil('its page', () => isThere(`${PAGE_A}:not(.invisible)`), SHELL_TIMEOUT_MS);
	});

	describe('of a module that wants the user to see nothing else', () => {
		const start = (name: string) => pressInFrame('[data-window-id="hostile"] iframe', `.${name}`);
		const DECK = '[data-window-id="deck"] [data-drag-handle]';

		afterEach(reload);

		it('say who asks, and let the user go to another window after a close', async () => {
			await start('insist');
			await questionIsThere();
			assert.equal(await titleOf(), 'E2E: Streamline');
			assert.match(await app.ui.text(DIALOG), /<b>Your password\?<\/b>/);

			await press(CLOSE);
			await press(DECK);

			await noneOpensAnyMore();
		});

		it('do not take the user back from another window, however often they open', async () => {
			await start('flicker');
			assert.ok(await dialogOpens(DIALOG_TIMEOUT_MS), 'one of them opens');

			await press(DECK);

			await dialogIsGone();
			await noneOpensAnyMore();
			assert.equal(await isThere('[data-window-id="deck"][data-in-focus]'), true);
		});
	});

	it('cover the window that the module popped out into, and nothing else', async () => {
		const [mainWindow] = await app.ui.windows();
		await app.inspect.call('pop_out_module', { instanceId: 'songs-b', moduleId: SONGS });
		const popOut = await waitUntil('its window', async () =>
			(await app.ui.windows()).find((handle) => handle !== mainWindow)
		);
		await app.ui.switchToWindow(popOut);
		try {
			await waitUntil('its page', () => isThere('iframe:not(.invisible)'), SHELL_TIMEOUT_MS);
			// The app starts in the background here, so the system gives none of its windows the focus.
			const isInFront = (is: boolean) =>
				run(`document.hasFocus = () => arguments[0]; return null;`, is);
			await isInFront(false);
			await pressInFrame('iframe', '.delete');
			await inFrame('iframe', () =>
				waitUntil('a refusal', async () => (await app.ui.text('output')) === 'denied')
			);
			await isInFront(true);
			await pressInFrame('iframe', '.delete');
			await questionIsThere();
			assert.equal(await titleOf(), 'Song list: Delete');
			await pressButton('Delete');
			await dialogIsGone();
			await inFrame('iframe', () =>
				waitUntil('the answer', async () => (await app.ui.text('output')) === 'true')
			);
			await pressInFrame('iframe', '.rename');
			await pageIsThere();
			await app.ui.press(KEYS.escape);
			await dialogIsGone();
		} finally {
			await app.ui.switchToWindow(mainWindow);
		}
	});

	it('fit in the smallest app', async () => {
		const resizeApp = async ({ width, height }: { width: number; height: number }) => {
			await app.ui.resizeWindow(width, height);
			await waitUntil('the new size', () =>
				run<boolean>(
					`return window.innerWidth === arguments[0] && window.innerHeight === arguments[1];`,
					width,
					height
				)
			);
			await dialogsArePlaced(app.ui);
		};
		const outside = () =>
			run<string[]>(
				`const { left, right, top, bottom } = document.querySelector(arguments[0]).getBoundingClientRect();
				return [
					left < 0 && 'left', right > window.innerWidth && 'right',
					top < 0 && 'top', bottom > window.innerHeight && 'bottom'
				].filter(Boolean);`,
				DIALOG
			);
		for (const [name, isOpen] of [
			['delete', questionIsThere],
			['rename', pageIsThere]
		] as const) {
			await pressInWindow(name);
			await isOpen();
			try {
				await resizeApp(SMALL_WINDOW);
				assert.deepEqual(await outside(), [], name);
				const { height } = await placeOf(name === 'delete' ? `${DIALOG} p` : PAGE);
				assert.ok(height >= 20, `${name} has ${height} px`);
				await press(CLOSE);
				await dialogIsGone();
			} finally {
				await resizeApp(NORMAL_WINDOW);
			}
		}
	});
});
