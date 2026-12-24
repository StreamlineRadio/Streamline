import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { after, before, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { dialogsArePlaced, dialogsOf } from './dialogs.ts';
import { measure, moved } from './encoders-window.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { describeWithIcecast, killSource, Listener, mountIsLive } from './icecast.ts';
import { readLogs, uniqueMount } from './stream.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
const STREAM_TIMEOUT_MS = 20_000;
/** A full test server is retried with a backoff of up to 30 s, while other tests stream to it. */
const ANSWER_TIMEOUT_MS = 120_000;
const MOUNT = uniqueMount('encoder-password');
const FIRST = 'password-a';
const SECOND = 'password-b';
const NO_PASSWORD = 'The encoder needs its password. Press Start to enter it.';
/** The server takes only its own password, so it refuses this one. No other text looks like it. */
const REFUSED_PASSWORD = `hackme-${process.pid}-${randomBytes(4).toString('hex')}`;

type Place = { x: number; y: number; width: number; height: number };

const encodersWindow = (id: string, x: number) => ({
	id,
	moduleId: 'streamline.encoders',
	title: id,
	x,
	y: 10,
	width: 560,
	height: 420,
	zIndex: 1,
	minimized: false,
	settingsJson: '{}'
});

await describeWithIcecast('the password of an encoder that has none stored', (icecast) => {
	let app: RunningApp;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);

	const clickButton = async (scope: string, label: string) => {
		const { x, y, width, height } = await waitUntil(`${label} in ${scope}`, () =>
			run<Place | null>(
				`const found = [...document.querySelectorAll(arguments[0] + ' button')].find(
					(button) => (button.title || button.textContent.trim()) === arguments[1]
				);
				if (!found) return null;
				const { x, y, width, height } = found.getBoundingClientRect();
				return { x, y, width, height };`,
				scope,
				label
			)
		);
		await app.ui.clickAt({ x: x + width / 2, y: y + height / 2 });
	};

	const cardOf = (windowId: string) => `[data-window-id="${windowId}"] li[data-encoder-id="main"]`;

	const cardState = (windowId = FIRST) =>
		run<string | null>(
			`return document.querySelector(arguments[0])?.dataset.state ?? null;`,
			cardOf(windowId)
		);

	const textOf = (selector: string) =>
		run<string>(`return document.querySelector(arguments[0])?.textContent.trim() ?? '';`, selector);

	const hasDialog = (windowId: string) =>
		run<boolean>(`return document.querySelector(arguments[0]) !== null;`, dialogsOf(windowId));

	/** Starts the encoder in the window and waits for the question, with the focus in its field. */
	const startAndGetAsked = async (windowId: string) => {
		await clickButton(cardOf(windowId), 'Start');
		await waitUntil('the question, with the focus in its field', () =>
			run<boolean>(
				`return document.activeElement?.matches(arguments[0] + ' input[type="password"]') ?? false;`,
				dialogsOf(windowId)
			)
		);
		await dialogsArePlaced(app.ui);
	};

	const tickRemember = async (windowId: string) => {
		const checkbox = `${dialogsOf(windowId)} input[type="checkbox"]`;
		await app.ui.click(checkbox);
		assert.equal(
			await run<boolean>(`return document.querySelector(arguments[0]).checked;`, checkbox),
			true
		);
	};

	const waitForState = (state: string, timeoutMs = ANSWER_TIMEOUT_MS) =>
		waitUntil(`the encoder to be ${state}`, async () => (await cardState()) === state, timeoutMs);

	const waitUntilLive = async () => {
		await waitForState('live');
		await waitUntil(
			'the mount on the server',
			() => mountIsLive(icecast, MOUNT),
			STREAM_TIMEOUT_MS
		);
	};

	const dismissToast = async () => {
		await run(
			`document.querySelector('[data-module-toasts] [data-toast-dismiss]').click(); return null;`
		);
		await waitUntil('the message to go', () =>
			run<boolean>(`return document.querySelector('[data-module-toasts] [role="alert"]') === null;`)
		);
	};

	/** The password must not be in what the page and the store hold, nor in what the app has logged. */
	const showsNowhere = async (password: string) => {
		const page = await run<string>(
			`return document.documentElement.outerHTML +
				[...document.querySelectorAll('input')].map((input) => input.value).join(' ');`
		);
		const store = JSON.stringify(await app.inspect.call('store_dump'));
		const logs = await readLogs(app.dataDir);
		const inHeader = Buffer.from(`source:${password}`).toString('base64');
		for (const [place, text] of Object.entries({ page, store, logs })) {
			assert.ok(!text.includes(password), `the password is in the ${place}`);
			assert.ok(!text.includes(inHeader), `the password is in the ${place}, as the server gets it`);
		}
	};

	before(
		async () => {
			app = await startApp({
				environment: {
					STREAMLINE_AUDIO_BACKEND: 'null',
					// No session bus: the run can't reach the keychain of the user who runs it.
					DBUS_SESSION_BUS_ADDRESS: 'unix:path=/nonexistent',
					RUST_LOG: 'debug'
				}
			});
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			await app.ui.resizeWindow(1280, 800);
			await app.inspect.call('rpc', {
				command: 'layout_save',
				args: {
					layout: {
						id: 'e2e',
						name: 'E2E',
						isActive: true,
						createdAt: 0,
						updatedAt: 0,
						instances: [encodersWindow(FIRST, 10), encodersWindow(SECOND, 600)]
					}
				}
			});
			await app.inspect.call('rpc', {
				command: 'encoder_save',
				args: {
					encoder: {
						name: 'Main',
						encoderId: 'main',
						bitrateKbps: 128,
						sampleRate: 48_000,
						channels: 2,
						host: icecast.host,
						port: icecast.port,
						tls: false,
						mount: MOUNT,
						username: null,
						passwordRef: 'encoder:main',
						publicListing: false,
						streamName: null,
						description: null,
						genre: null,
						url: null
					}
				}
			});
			await app.ui.reload();
			await ignoreFocusLossOfTheSystem(app);
			await waitUntil(
				'the encoder in both windows',
				async () => (await cardState(FIRST)) === 'off' && (await cardState(SECOND)) === 'off',
				SHELL_TIMEOUT_MS
			);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
	});

	it('asks for it in the window that starts the encoder, and a cancel leaves the encoder off and says why', async () => {
		const parts = { first: await measure(app, FIRST), second: await measure(app, SECOND) };

		await startAndGetAsked(FIRST);

		assert.equal(await textOf(`${dialogsOf(FIRST)} [id^="modal-title"]`), 'Password for Main');
		assert.equal(await hasDialog(SECOND), false);
		assert.deepEqual(moved(parts.first, await measure(app, FIRST)), []);
		assert.deepEqual(moved(parts.second, await measure(app, SECOND)), []);

		await app.ui.typeInFocused(icecast.sourcePassword);
		await clickButton(dialogsOf(FIRST), 'Cancel');

		await waitUntil('the question to close', async () => !(await hasDialog(FIRST)));
		await waitUntil('the message', async () =>
			(await textOf(`[data-window-id="${FIRST}"] [data-module-toasts]`)).includes(
				"Main didn't start. It needs the source password."
			)
		);
		assert.equal(await textOf(`[data-window-id="${SECOND}"] [data-module-toasts]`), '');
		for (const windowId of [FIRST, SECOND]) {
			assert.equal(await cardState(windowId), 'stopped');
			assert.equal(await textOf(`${cardOf(windowId)} [data-slot="detail"]`), NO_PASSWORD);
		}
		assert.deepEqual(moved(parts.first, await measure(app, FIRST)), []);
		assert.equal(await mountIsLive(icecast, MOUNT), false);
		await dismissToast();
	});

	it(
		'asks again after the server refused what was entered, remembered or not, which shows nowhere',
		{ timeout: ANSWER_TIMEOUT_MS + 60_000 },
		async () => {
			await startAndGetAsked(FIRST);
			await app.ui.typeInFocused(REFUSED_PASSWORD);
			await tickRemember(FIRST);
			await clickButton(dialogsOf(FIRST), 'Start');

			await waitForState('failed');
			assert.equal(await hasDialog(FIRST), false);
			assert.equal(
				await textOf(`${cardOf(FIRST)} [data-slot="detail"]`),
				'The server refused the user name or password.'
			);
			await showsNowhere(REFUSED_PASSWORD);

			await startAndGetAsked(FIRST);
		}
	);

	it(
		'streams with the entered password, and one answer is enough for two windows that ask',
		{ timeout: ANSWER_TIMEOUT_MS + 60_000 },
		async () => {
			assert.equal(await hasDialog(FIRST), true);
			await startAndGetAsked(SECOND);
			assert.equal(await hasDialog(FIRST), true);

			await app.ui.typeInFocused(icecast.sourcePassword);
			await clickButton(dialogsOf(SECOND), 'Start');

			await waitUntilLive();
			assert.equal(await hasDialog(FIRST), false);
			assert.equal(await hasDialog(SECOND), false);
			await showsNowhere(icecast.sourcePassword);
		}
	);

	it(
		'connects again with the same password when the server drops the stream, without asking',
		{ timeout: ANSWER_TIMEOUT_MS + 60_000 },
		async () => {
			const listener = await Listener.join(icecast, MOUNT);

			await killSource(icecast, MOUNT);

			await waitUntil(
				'the stream to drop',
				async () => listener.hasEnded && (await cardState()) !== 'live',
				STREAM_TIMEOUT_MS
			);
			await waitUntilLive();
			assert.equal(await hasDialog(FIRST), false);
			assert.equal(await hasDialog(SECOND), false);
		}
	);

	it(
		'keeps the password when the running encoder is saved, and starts again without asking',
		{ timeout: ANSWER_TIMEOUT_MS + 60_000 },
		async () => {
			const listener = await Listener.join(icecast, MOUNT);

			await clickButton(cardOf(FIRST), 'Edit');
			await waitUntil('the dialog', () => hasDialog(FIRST));
			await dialogsArePlaced(app.ui);
			await clickButton(dialogsOf(FIRST), 'Save');

			await waitUntil('the first stream to end', async () => listener.hasEnded, STREAM_TIMEOUT_MS);
			await waitUntilLive();
			assert.equal(await hasDialog(FIRST), false);
		}
	);

	it('forgets the password when the encoder stops, so the next start asks for it', async () => {
		await clickButton(cardOf(FIRST), 'Stop');
		await waitForState('stopped');

		await startAndGetAsked(FIRST);

		assert.equal(
			await run<string>(
				`return document.querySelector(arguments[0] + ' input').value;`,
				dialogsOf(FIRST)
			),
			''
		);
		await app.ui.press(KEYS.escape);
		await waitUntil('the question to close', async () => !(await hasDialog(FIRST)));
	});

	it(
		'starts again without asking when the user had it remembered',
		{ timeout: 2 * ANSWER_TIMEOUT_MS + 60_000 },
		async () => {
			await startAndGetAsked(FIRST);
			await tickRemember(FIRST);
			await run(
				`document.querySelector(arguments[0] + ' input[type="password"]').focus(); return null;`,
				dialogsOf(FIRST)
			);
			await app.ui.typeInFocused(icecast.sourcePassword);
			await app.ui.press(KEYS.enter);
			await waitUntilLive();

			await clickButton(cardOf(FIRST), 'Stop');
			await waitForState('stopped');
			await clickButton(cardOf(SECOND), 'Start');

			await waitUntilLive();
			assert.equal(await hasDialog(FIRST), false);
			assert.equal(await hasDialog(SECOND), false);
			await showsNowhere(icecast.sourcePassword);
		}
	);
});
