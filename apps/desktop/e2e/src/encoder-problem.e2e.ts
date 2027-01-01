import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createServer, type AddressInfo, type Server } from 'node:net';
import { after, before, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { describeWithIcecast } from './icecast.ts';
import { startStream, uniqueMount } from './stream.ts';
import { toastsAreInPlace } from './toasts.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
const MOUNT = uniqueMount('encoder-problem');
const LIVE_TIMEOUT_MS = 20_000;
const MESSAGES = '[data-toast-id] [role="alert"]';
/** 58 of the 60 characters that a message shows of a name. */
const LONG_NAME = 'Streamline-Radio-Saturday-Night-Live-From-The-Harbour-2027';

/** More than the 30 seconds that an encoder may be down, and than the longest wait for a retry. */
const KEEPS_FAILING_TIMEOUT_MS = 45_000;

const stopped = (name: string) =>
	`The encoder \u2068${name}\u2069 stopped. The server refused the user name or password.`;
const keepsFailing = (name: string, reason: string) =>
	`The encoder \u2068${name}\u2069 isn't live. ${reason} It keeps trying.`;

/** Listens on `port` and answers every source that the server is full. */
const fullServer = async (port: number): Promise<Server> => {
	const server = createServer((socket) => {
		socket.on('error', () => {});
		socket.once('data', () =>
			socket.end('HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\n\r\n')
		);
	});
	await once(server.listen(port, '127.0.0.1'), 'listening');
	return server;
};

/** A port that nothing listens on. */
const closedPort = async (): Promise<number> => {
	const server = createServer();
	await once(server.listen(0, '127.0.0.1'), 'listening');
	const { port } = server.address() as AddressInfo;
	server.close();
	await once(server, 'close');
	return port;
};

/** A layout without an Encoders window. */
const LAYOUT = {
	id: 'e2e',
	name: 'E2E',
	isActive: true,
	createdAt: 0,
	updatedAt: 0,
	instances: [
		{ id: 'library-a', moduleId: 'streamline.library', title: 'library', x: 10, y: 10 },
		{ id: 'deck-a', moduleId: 'streamline.deck', title: 'deck', x: 640, y: 10 }
	].map((window) => ({
		...window,
		width: 600,
		height: 400,
		zIndex: 1,
		minimized: false,
		settingsJson: '{}'
	}))
};

await describeWithIcecast(
	'an encoder with a problem while no Encoders window is open',
	(icecast) => {
		let app: RunningApp;

		const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);

		/** What the messages at the top of the app say, the newest first. */
		const messages = () =>
			run<string[]>(
				`return [...document.querySelectorAll(arguments[0])].map((message) => message.textContent.trim());`,
				MESSAGES
			);

		const waitForMessages = (expected: string[], timeoutMs?: number) =>
			waitUntil(
				`the messages ${JSON.stringify(expected)}`,
				async () => JSON.stringify(await messages()) === JSON.stringify(expected),
				timeoutMs
			);

		/** The place and the size of everything on the page but the messages. */
		const placesOfTheRest = () =>
			run<string[]>(
				`const stack = document.querySelector('[data-toast-id]')?.parentElement;
			return [...document.querySelectorAll('header, header *, main, main *, footer, footer *')]
				.filter((element) => !stack?.contains(element))
				.map((element) => {
					const { x, y, width, height } = element.getBoundingClientRect();
					return [element.tagName, x, y, width, height].join(' ');
				});`
			);

		/** The place and the size of each message and of its buttons. */
		const placesOfTheMessages = () =>
			run<string[]>(
				`return [...document.querySelectorAll('[data-toast-id], [data-toast-id] button')]
				.map((element) => {
					const { x, y, width, height } = element.getBoundingClientRect();
					return [element.tagName, x, y, width, height].join(' ');
				});`
			);

		/** A server with this password refuses it, and an encoder doesn't try that again. */
		const startRefused = (encoderId: string) =>
			startStream(app.inspect, icecast, MOUNT, `not-${icecast.sourcePassword}`, encoderId);

		/** Saves the encoder under another name, as its dialog does. */
		const rename = async (encoderId: string, name: string) => {
			const saved = await app.inspect.call<{ encoderId: string }[]>('rpc', {
				command: 'encoder_list',
				args: {}
			});
			const encoder = { ...saved.find((one) => one.encoderId === encoderId), name };
			await app.inspect.call('rpc', { command: 'encoder_save', args: { encoder } });
		};

		/** Whether a message has a text that scrolls, which is then a stop for Tab. */
		const hasTabStop = () =>
			run<boolean>(
				`return document.querySelector(arguments[0] + ' [tabindex="0"]') !== null;`,
				MESSAGES
			);

		const reload = async () => {
			await app.ui.reload();
			await ignoreFocusLossOfTheSystem(app);
			await waitUntil(
				'the windows',
				() =>
					run<boolean>(`return document.querySelectorAll('section[data-window-id]').length === 2;`),
				SHELL_TIMEOUT_MS
			);
		};

		before(
			async () => {
				app = await startApp({
					environment: {
						STREAMLINE_AUDIO_BACKEND: 'null',
						LANGUAGE: 'en',
						// No session bus: the run can't reach the keychain of the user who runs it.
						DBUS_SESSION_BUS_ADDRESS: 'unix:path=/nonexistent'
					}
				});
				await waitUntil(
					'the menu bar',
					async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
					SHELL_TIMEOUT_MS
				);
				await app.ui.resizeWindow(1280, 800);
				await app.inspect.call('rpc', { command: 'layout_save', args: { layout: LAYOUT } });
				await reload();
			},
			{ timeout: 120_000 }
		);

		after(async () => {
			await app?.stop();
		});

		it('says at the top of the app which encoder the server refused, and nothing else moves', async () => {
			const before = await placesOfTheRest();
			assert.ok(before.length > 50, `only ${before.length} elements`);

			await startRefused('main');

			await waitForMessages([stopped('main')]);
			await toastsAreInPlace(app.ui);
			assert.equal(await run(`return document.querySelector('[data-encoder-list]');`), null);
			assert.deepEqual(await placesOfTheRest(), before);
		});

		it('has one message for each encoder', async () => {
			await startRefused('backup');

			await waitForMessages([stopped('backup'), stopped('main')]);
		});

		it('shows a page that starts over the problems that are still there, and not one that the user closed', async () => {
			await reload();
			await waitForMessages([stopped('backup'), stopped('main')]);
			await toastsAreInPlace(app.ui);

			await app.ui.click(`${MESSAGES} [data-toast-dismiss]`);
			await waitForMessages([stopped('main')]);

			await reload();
			await waitForMessages([stopped('main')]);
		});

		it('closes the message once the encoder starts, and a stop by the user gives none', async () => {
			await startStream(app.inspect, icecast, MOUNT);
			await waitForMessages([]);
			await waitUntil(
				'the encoder to be live',
				async () => JSON.stringify(await app.inspect.call('store_dump')).includes('"state":"live"'),
				LIVE_TIMEOUT_MS
			);

			await app.inspect.call('rpc', { command: 'encoder_stop', args: { encoderId: 'main' } });

			await waitUntil('the encoder to stop', async () =>
				JSON.stringify(await app.inspect.call('store_dump')).includes('"state":"stopped"')
			);
			assert.deepEqual(await messages(), []);
		});

		it(
			'says that a server that is not there cannot be reached, and changes that in place',
			{ timeout: 150_000 },
			async () => {
				// The smallest window has the most lines, so a longer text shows there first.
				await app.ui.resizeWindow(320, 240);
				await startRefused('main');
				await waitForMessages([stopped('main')]);
				const port = await closedPort();
				const nowhere = { host: '127.0.0.1', port, sourcePassword: 'hackme' };
				await startStream(app.inspect, nowhere, '/nowhere', 'hackme', 'ghost');

				await waitForMessages(
					[keepsFailing('ghost', "Can't reach the server."), stopped('main')],
					KEEPS_FAILING_TIMEOUT_MS
				);
				await toastsAreInPlace(app.ui);
				const messagesBefore = await placesOfTheMessages();
				const restBefore = await placesOfTheRest();
				await run(`document.querySelector(arguments[0]).dataset.same = 'yes';`, MESSAGES);

				const server = await fullServer(port);
				try {
					await waitForMessages(
						[keepsFailing('ghost', 'The server has no room for another source.'), stopped('main')],
						KEEPS_FAILING_TIMEOUT_MS
					);
				} finally {
					server.close();
				}
				await toastsAreInPlace(app.ui);

				assert.equal(
					await run(`return document.querySelector(arguments[0]).dataset.same;`, MESSAGES),
					'yes'
				);
				assert.deepEqual(await placesOfTheMessages(), messagesBefore);
				assert.deepEqual(await placesOfTheRest(), restBefore);

				await app.inspect.call('rpc', { command: 'encoder_stop', args: { encoderId: 'ghost' } });
				await app.inspect.call('rpc', { command: 'encoder_stop', args: { encoderId: 'main' } });
				await waitForMessages([]);
			}
		);

		it('fits a message with a long name in a window of 320 by 240, with its X', async () => {
			await startRefused(LONG_NAME);

			await waitForMessages([stopped(LONG_NAME)]);
			await toastsAreInPlace(app.ui);
			const [width, height, ...outside] = await run<[number, number, ...string[]]>(
				`const inside = ({ left, top, right, bottom }) =>
					left >= 0 && top >= 0 && right <= window.innerWidth && bottom <= window.innerHeight;
				const parts = [...document.querySelectorAll('[data-toast-id], [data-toast-id] button')];
				return [
					window.innerWidth,
					window.innerHeight,
					...parts
						.filter((element) => !inside(element.getBoundingClientRect()))
						.map((element) => element.tagName + ' ' + JSON.stringify(element.getBoundingClientRect()))
				];`
			);
			assert.deepEqual([width, height], [320, 240]);
			assert.deepEqual(outside, []);
		});

		it('lets the keyboard scroll a text that is too long for a very low window', async () => {
			assert.equal(await hasTabStop(), false);

			await app.ui.resizeWindow(320, 180);
			await waitUntil('the tab stop', hasTabStop);
			await toastsAreInPlace(app.ui);
			const messagesBefore = await placesOfTheMessages();
			await run(
				`document.querySelector(arguments[0] + ' [data-toast-dismiss]').focus();`,
				MESSAGES
			);
			await app.ui.press(KEYS.shift, KEYS.tab);

			const inFocus = () =>
				run<{ name?: string; top: number; end: number }>(
					`const box = document.activeElement;
					return {
						name: document.getElementById(box.getAttribute('aria-labelledby'))?.textContent.trim(),
						top: Math.round(box.scrollTop),
						end: box.scrollHeight - box.clientHeight
					};`
				);
			const { name, top, end } = await inFocus();
			assert.equal(name, stopped(LONG_NAME));
			assert.ok(top === 0 && end > 0, `at ${top} of ${end}`);

			const scrollsTo = (key: string, isThere: (top: number) => boolean) =>
				app.ui
					.press(key)
					.then(() => waitUntil('the text to scroll', async () => isThere((await inFocus()).top)));
			await scrollsTo(KEYS.down, (at) => at > 0);
			await scrollsTo(KEYS.end, (at) => at >= end - 1);
			await scrollsTo(KEYS.home, (at) => at === 0);
			await scrollsTo(KEYS.pageDown, (at) => at > 0);
			assert.deepEqual(await placesOfTheMessages(), messagesBefore);

			await app.ui.press(KEYS.tab);
			assert.equal(
				await run(`return document.activeElement.matches('[data-toast-dismiss]');`),
				true
			);

			await app.ui.resizeWindow(1280, 800);
			await waitUntil('no tab stop', async () => !(await hasTabStop()));
		});

		it('gives the message of an encoder that stopped its new name, in place', async () => {
			await run(`document.querySelector(arguments[0]).dataset.same = 'yes';`, MESSAGES);

			// The user closed the message of this one, so it stays gone.
			await rename('backup', 'Night show');
			await rename(LONG_NAME, 'Evening show');

			await waitForMessages([stopped('Evening show')]);
			assert.equal(
				await run(`return document.querySelector(arguments[0]).dataset.same;`, MESSAGES),
				'yes'
			);
		});
	}
);
