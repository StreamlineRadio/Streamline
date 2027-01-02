import assert from 'node:assert/strict';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { COMPILE_TIMEOUT_MS } from './load-module.ts';
import { moduleScript, packModule } from './module-package.ts';
import { silentWav } from './silent-wav.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const SONG_SECONDS = 60;
const FRAMES_PER_SECOND = 48_000;
const DECK = 'streamline.deck';
const DECK_INTERFACE = 'streamline:deck@1';
const REMOTE = 'com.example.remote';
const SONG_WITH_COVER = 'd2cb26a4358f79c069d3542f5dfec22b';
const SONG_WITHOUT_COVER = '00000000000000000000000000000000';
/** An orange JPEG, 3 pixels wide and 2 high. */
const COVER =
	'/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAFA3PEY8MlBGQUZaVVBfeMiCeG5uePWvuZHI////////////////////////////////////////////////////2wBDAVVaWnhpeOuCguv/////////////////////////////////////////////////////////////////////////wAARCAACAAMDASIAAhEBAxEB/8QAFQABAQAAAAAAAAAAAAAAAAAAAAP/xAAUEAEAAAAAAAAAAAAAAAAAAAAA/8QAFQEBAQAAAAAAAAAAAAAAAAAAAwT/xAAUEQEAAAAAAAAAAAAAAAAAAAAA/9oADAMBAAIRAxEAPwCoCYr/2Q==';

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

interface Shown {
	instanceId: string;
	decks: Record<string, Record<string, unknown>>;
	kinds: string[];
	errors: string[];
	answers: Record<string, Answer>;
}

interface Rect {
	x: number;
	y: number;
	width: number;
	height: number;
}

const overlap = (a: Rect, b: Rect) =>
	a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height;

type Answer = { value: unknown } | { error: { name: string; kind?: string; reason?: string } };

describe('what a module does with hostApi, in the real app', () => {
	let dataDir: string;
	let app: RunningApp;
	let lastId = 0;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);

	/** Keeps what the module in each window told the window around it last. */
	const listenToModules = () =>
		run(
			`window.shownIn = {};
			window.addEventListener('message', ({ source, data }) => {
				const frame = [...document.querySelectorAll('iframe')].find(
					(candidate) => candidate.contentWindow === source
				);
				const windowId = frame?.closest('[data-window-id]').dataset.windowId;
				if (windowId && data.shown) window.shownIn[windowId] = data.shown;
			});
			return null;`
		);
	const shownIn = (windowId: string) =>
		waitUntil(
			`the module in ${windowId}`,
			() => run<Shown | null>('return window.shownIn[arguments[0]] ?? null;', windowId),
			COMPILE_TIMEOUT_MS
		);

	/** Has the module in the window do something with its `hostApi`. */
	const ask = async (windowId: string, action: string, ...args: unknown[]): Promise<Answer> => {
		const id = ++lastId;
		await run(
			`document
				.querySelector('[data-window-id="' + arguments[0] + '"] iframe')
				.contentWindow.postMessage(arguments[1], '*');
			return null;`,
			windowId,
			{ id, action, args }
		);
		return waitUntil(`the answer to ${action}`, async () => (await shownIn(windowId)).answers[id]);
	};
	const rpc = (windowId: string, command: string, payload?: object, instanceId = 'deck-1') =>
		ask(windowId, 'rpc', instanceId, DECK_INTERFACE, command, payload);
	const refused = (kind: string, reason?: string): Answer => ({
		error: { name: 'HostError', kind, ...(reason && { reason }) }
	});

	/**
	 * What WebKit does once in a while when it cuts off a module that hangs: the host does the command,
	 * the page never gets the answer, and the host then has the page subscribe again (page_watch.rs).
	 */
	const loseAnswersTo = (command: string) =>
		run(
			`const [command] = arguments;
			const send = window.fetch;
			window.fetch = (...request) => {
				const answer = send(...request);
				if (!String(request[0]).endsWith('/' + command)) return answer;
				setTimeout(() => {
					if (window.fetch === send) return;
					window.fetch = send;
					window.dispatchEvent(new Event('host-updates-lost'));
				}, 300);
				return new Promise(() => {});
			};
			return null;`,
			command
		);

	/** Holds the next answer back until the page has subscribed again, as if the command took that long. */
	const delayAnswerTo = (command: string) =>
		run(
			`const [command] = arguments;
			const send = window.fetch;
			let subscribed;
			const subscribesAgain = new Promise((resolve) => (subscribed = resolve));
			window.fetch = async (...request) => {
				const answer = await send(...request);
				if (String(request[0]).endsWith('/store_subscribe')) setTimeout(subscribed, 500);
				if (!String(request[0]).endsWith('/' + command)) return answer;
				window.dispatchEvent(new Event('host-updates-lost'));
				await subscribesAgain;
				window.fetch = send;
				return answer;
			};
			return null;`,
			command
		);

	const deckIn = async (windowId: string) => (await shownIn(windowId)).decks['deck-1'] ?? {};
	const toastsIn = (windowId: string) =>
		run<string[]>(
			`const toasts = '[data-window-id="' + arguments[0] + '"] [data-toast-id]:not([inert])';
			return [...document.querySelectorAll(toasts)].map(({ textContent }) => textContent.trim());`,
			windowId
		);

	before(
		async () => {
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			await writeFile(path.join(dataDir, 'song.wav'), silentWav(SONG_SECONDS));
			const covers = path.join(dataDir, 'cache/art/64');
			await mkdir(covers, { recursive: true });
			await writeFile(path.join(covers, `${SONG_WITH_COVER}.jpg`), Buffer.from(COVER, 'base64'));
			const packageFile = path.join(dataDir, 'remote.slplugin');
			const ui = { 'index.js': moduleScript('remote') };
			await writeFile(
				packageFile,
				packModule(REMOTE, ui, { controls: [DECK_INTERFACE], isSingleton: true })
			);
			app = await startApp({
				dataDir,
				environment: { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: 'en' }
			});
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			await app.inspect.call('load_module', { path: packageFile });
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
							moduleWindow('deck-1', DECK, 16, 16, 1),
							moduleWindow('remote-1', REMOTE, 16, 270, 2),
							moduleWindow('remote-2', REMOTE, 450, 270, 3)
						]
					}
				}
			});
			await app.ui.reload();
			await listenToModules();
			await shownIn('remote-1');
			await shownIn('remote-2');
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
			await waitUntil('the song', async () => (await deckIn('remote-1')).isReady === true);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	/** All of it, in a window of the app and in one of its own. */
	const testsIn = (windowId: string) => {
		it('knows its instance, which is the same one in every window of a singleton', async () => {
			assert.equal((await shownIn(windowId)).instanceId, REMOTE);
		});

		it('controls the deck and follows it', async () => {
			assert.deepEqual(await rpc(windowId, 'play'), { value: null });
			await waitUntil('the deck to play', async () => {
				const { isPlaying, position } = await deckIn(windowId);
				return isPlaying === true && (position as number) > 0.2;
			});

			assert.deepEqual(await rpc(windowId, 'pause'), { value: null });
			await waitUntil(
				'the deck to pause',
				async () => (await deckIn(windowId)).isPlaying === false
			);
			const { kinds } = await shownIn(windowId);
			assert.ok(kinds.includes('live') && kinds.includes('patch'), String(kinds));
		});

		it('has its commands done in the order in which it sent them', async () => {
			const places = [31, 7, 42, 3, 28, 11, 50, 5, 19];
			for (const last of [12, 34, 23]) {
				await ask(windowId, 'seekInOrder', 'deck-1', [...places, last]);
				await waitUntil(
					`the deck at ${last} seconds`,
					async () => (await deckIn(windowId)).position === last
				);
			}
		});

		it('has the deck play from exactly the frame of the engine that it planned', async () => {
			const secondsLeft = 5;
			await rpc(windowId, 'seek', { seconds: SONG_SECONDS - secondsLeft });
			await waitUntil(
				'the seek',
				async () => (await deckIn(windowId)).position === SONG_SECONDS - secondsLeft
			);
			const planIn = async (frames: number) => {
				const answer = await ask(windowId, 'playIn', 'deck-1', frames);
				assert.ok('value' in answer, JSON.stringify(answer));
				return answer.value as { frame: number; plan: number };
			};
			const { plan } = await planIn(3600 * FRAMES_PER_SECOND);
			const { frame } = await planIn(FRAMES_PER_SECOND);

			const endsAt = await waitUntil('the start', async () => (await deckIn(windowId)).endsAt);

			assert.equal(endsAt, frame + secondsLeft * FRAMES_PER_SECOND);
			assert.equal((await deckIn(windowId)).isPlaying, true);
			assert.deepEqual(await rpc(windowId, 'pause'), { value: null });
			assert.deepEqual(await rpc(windowId, 'cancelPlan', { plan }), { value: true });
			assert.deepEqual(await rpc(windowId, 'cancelPlan', { plan }), { value: false });
		});

		it('hears why a command is refused', async () => {
			assert.deepEqual(
				await rpc(windowId, 'load', { song: 'none' }),
				refused('failed', 'unknownSong')
			);
			assert.deepEqual(await rpc(windowId, 'play', {}, 'deck-9'), refused('unavailable'));
			assert.deepEqual(await rpc(windowId, 'explode'), refused('unknownCommand'));
			const tooLarge = { song: 'x'.repeat(2 ** 20) };
			assert.deepEqual(await rpc(windowId, 'load', tooLarge), refused('tooLarge'));
			assert.deepEqual((await shownIn(windowId)).errors, ['unknownInterface']);
		});

		it('gets the answer to a command that takes longer than the page needs to subscribe again', async () => {
			await delayAnswerTo('module_rpc');

			assert.deepEqual(await rpc(windowId, 'seek', { seconds: 13 }), { value: null });
		});

		it('hears that the answer to a command got lost, and the next one is done', async () => {
			await loseAnswersTo('module_rpc');

			assert.deepEqual(
				await rpc(windowId, 'seek', { seconds: 17 }),
				refused('failed', 'the answer got lost, so nobody knows whether it was done')
			);
			assert.deepEqual(await rpc(windowId, 'seek', { seconds: 41 }), { value: null });
		});

		it('follows the deck again when the answer to a subscription got lost', async () => {
			await loseAnswersTo('module_subscribe');
			await run(`window.dispatchEvent(new Event('host-updates-lost')); return null;`);
			await waitUntil('the page to subscribe again', () =>
				run<boolean>(`return !String(window.fetch).includes('host-updates-lost');`)
			);

			for (const seconds of [29, 23]) {
				await rpc(windowId, 'seek', { seconds });
				await waitUntil(
					`the deck at ${seconds} seconds`,
					async () => (await deckIn(windowId)).position === seconds
				);
			}
		});

		it('gets the cover of a song', async () => {
			assert.deepEqual(await ask(windowId, 'showCover', SONG_WITH_COVER), {
				value: { type: 'image/jpeg', width: 3, height: 2 }
			});
			assert.deepEqual(await ask(windowId, 'showCover', SONG_WITHOUT_COVER), { value: null });
			const outside = await ask(windowId, 'showCover', '../../../streamline.db');
			assert.equal('error' in outside && outside.error.kind, 'failed');
		});

		it('shows a message in its own window, and closes it', async () => {
			const toast = { kind: 'warning', text: 'No <b>jingles</b>.', lasting: true };
			await ask(windowId, 'showToast', toast);
			await waitUntil('the message', async () =>
				(await toastsIn(windowId)).some((text) => text.startsWith(toast.text))
			);

			await ask(windowId, 'closeToasts');
			await waitUntil('no message', async () => (await toastsIn(windowId)).length === 0);
		});
	};

	describe('docked', () => testsIn('remote-1'));

	it('shows a message in no other window of the module', async () => {
		await ask('remote-1', 'showToast', { kind: 'info', text: 'Only here.', lasting: true });
		await waitUntil('the message', async () => (await toastsIn('remote-1')).length === 1);
		assert.deepEqual(await toastsIn('remote-2'), []);
		await ask('remote-1', 'closeToasts');
	});

	describe('popped out', () => {
		let mainWindow: string;
		let ownWindow: string;

		before(async () => {
			[mainWindow] = await app.ui.windows();
			await app.inspect.call('pop_out_module', { instanceId: 'remote-2', moduleId: REMOTE });
			ownWindow = await waitUntil('its window', async () =>
				(await app.ui.windows()).find((handle) => handle !== mainWindow)
			);
			await app.ui.switchToWindow(ownWindow);
			await waitUntil('its page', () => run<boolean>(`return document.readyState === 'complete';`));
			await listenToModules();
			await waitUntil('the deck', async () => (await deckIn('remote-2')).isReady === true);
		});

		after(() => app.ui.switchToWindow(mainWindow));

		testsIn('remote-2');

		/** What the user can press on the messages, and where the module itself is. */
		const controls = () =>
			run<{ icon: Rect | null; close: Rect | null; onMessages: Rect[]; frame: Rect }>(
				`const rectOf = (element) => element?.getBoundingClientRect().toJSON() ?? null;
				const message = '[data-toast-id]:not([inert])';
				return {
					icon: rectOf(document.querySelector('button[title^="Show"][title*="problem"]')),
					close: rectOf(document.querySelector(message + ' [data-toast-dismiss]')),
					onMessages: [...document.querySelectorAll(message + ' button')].map(rectOf),
					frame: rectOf(document.querySelector('iframe'))
				};`
			);
		const shownMessage = (text: string) =>
			waitUntil(`"${text}" in its place`, () =>
				run<boolean>(
					`const messages = [...document.querySelectorAll('[data-toast-id]:not([inert])')];
					return messages.length === 1 && messages[0].textContent.trim().startsWith(arguments[0]) &&
						messages[0].getAnimations().length === 0;`,
					text
				)
			);
		const press = ({ x, y, width, height }: Rect) =>
			app.ui.clickAt({ x: x + width / 2, y: y + height / 2 });

		for (const [width, height] of [
			[480, 360],
			[200, 150]
		]) {
			it(`keeps the icon of a hidden problem off the messages, at ${width}x${height}`, async () => {
				await app.ui.resizeWindow(width, height);
				await waitUntil('its size', () =>
					run<boolean>(
						'return innerWidth === arguments[0] && innerHeight === arguments[1];',
						width,
						height
					)
				);
				const problem = 'The jingles are gone.';
				const long = 'A message that is too long for two lines. '.repeat(4);
				await ask('remote-2', 'showToast', { kind: 'error', text: problem, lasting: true });
				await shownMessage(problem);
				const before = await controls();
				await press(before.close!);
				await waitUntil('the icon', async () => (await controls()).icon);
				await ask('remote-2', 'showToast', { kind: 'warning', text: long });
				await shownMessage(long.trim());

				const assertThatNothingIsUnderTheIcon = async () => {
					const { icon, onMessages, frame } = await controls();
					assert.equal(onMessages.length, 2, 'the arrow for the whole message, and the X');
					for (const button of onMessages) {
						assert.ok(!overlap(icon!, button), JSON.stringify({ icon, button }));
					}
					assert.deepEqual(frame, before.frame, 'nothing moved');
				};
				await assertThatNothingIsUnderTheIcon();
				const [arrow] = (await controls()).onMessages;
				await press(arrow);
				await assertThatNothingIsUnderTheIcon();
				await press((await controls()).close!);
				await waitUntil('no message', async () => (await toastsIn('remote-2')).length === 0);

				await press((await controls()).icon!);
				await shownMessage(problem);
				assert.equal((await controls()).icon, null);
				await ask('remote-2', 'closeToasts');
				await waitUntil('no message', async () => (await toastsIn('remote-2')).length === 0);
			});
		}
	});
});
