import assert from 'node:assert/strict';
import { connect, createServer, type AddressInfo, type Server, type Socket } from 'node:net';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { dialogsArePlaced } from './dialogs.ts';
import { describeWithIcecast, mountIsLive, type Icecast } from './icecast.ts';
import { cardPartsCutOff, liveBadgeCutOff, measure, moved, type Rects } from './encoders-window.ts';
import { storePassword, uniqueMount } from './stream.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const STREAM_TIMEOUT_MS = 20_000;
/**
 * The Rust streaming tests can fill the test server while they run next to this one. A full server
 * is retried with a backoff of up to 30 s, so an answer can wait for them to end.
 */
const ANSWER_TIMEOUT_MS = 120_000;
const MOUNT = uniqueMount('layout');
const OTHER_MOUNT = uniqueMount('layout-denied');
const HELD_MOUNT = uniqueMount('layout-held');
/** The server drops a source that sends nothing for 10 s. */
const HOLD_INTERVAL_MS = 1_000;
const FORMAT = /^MP3 · 128 kbps · 48 kHz · Stereo$/;
const COUNTS = /^Time\s*\d\d:\d\d:\d\d\s*Data/;

/** The window sizes: the one the encoders window opens with, and the smallest a window can be. */
const SIZES = [
	{ name: 'its usual size', width: 560, height: 420 },
	{ name: 'the smallest size', width: 200, height: 150 }
];

interface Encoder {
	id: string;
	mount: string;
	password: (icecast: Icecast) => string;
}

/** Names are short on purpose: a name that does not fit is cut by the width of the state next to it. */
const ENCODERS: Encoder[] = [
	{ id: 'main', mount: MOUNT, password: ({ sourcePassword }) => sourcePassword },
	{ id: 'taken', mount: MOUNT, password: ({ sourcePassword }) => sourcePassword },
	{ id: 'denied', mount: OTHER_MOUNT, password: () => 'wrong' },
	{ id: 'held', mount: HELD_MOUNT, password: ({ sourcePassword }) => sourcePassword }
];

/**
 * A proxy to the test server, for the stream of one encoder. The test can cut the app off from the
 * server and keep the server's side open: the server then still holds the connection, as it does
 * for a stream that timed out.
 */
class Proxy {
	readonly #server: Server;
	readonly #pairs: Array<{ app: Socket; server: Socket }> = [];
	port = 0;

	constructor(icecast: Icecast) {
		this.#server = createServer((app) => {
			const server = connect(icecast.port, icecast.host);
			this.#pairs.push({ app, server });
			app.pipe(server);
			server.pipe(app);
			for (const socket of [app, server]) socket.on('error', () => {});
		});
	}

	async start(): Promise<void> {
		await new Promise<void>((resolve) => this.#server.listen(0, '127.0.0.1', resolve));
		this.port = (this.#server.address() as AddressInfo).port;
	}

	/** Hangs up on the app, and keeps the connection to the server until `releaseServer`, however late the app retries. */
	cutApp(): void {
		for (const { app, server } of this.#pairs) {
			if (app.destroyed) continue;
			app.unpipe(server);
			server.unpipe(app);
			app.destroy();
			const hold = setInterval(() => server.write(Buffer.alloc(100)), HOLD_INTERVAL_MS);
			server.once('close', () => clearInterval(hold));
		}
	}

	/** Lets go of the connections to the server that the app is cut off from. */
	releaseServer(): void {
		for (const { app, server } of this.#pairs) if (app.destroyed) server.destroy();
	}

	close(): void {
		for (const { app, server } of this.#pairs) {
			app.destroy();
			server.destroy();
		}
		this.#server.close();
	}
}

await describeWithIcecast('the encoders window in the real app', (icecast) => {
	/** The stream of the encoder `held` goes through this, so that the test can hold its connection. */
	const proxy = new Proxy(icecast);

	before(() => proxy.start());
	after(() => proxy.close());

	for (const size of SIZES) {
		describe(`at ${size.name}, ${size.width} by ${size.height} px`, () => {
			let app: RunningApp;
			let baseline: Rects;

			const cardState = (encoderId: string) =>
				app.ui.executeScript<string | null>(
					`return document.querySelector('li[data-encoder-id="${encoderId}"]')?.dataset.state ?? null;`
				);

			/** The second row of a card: the counts while it streams, else the message, else the format. */
			const detailText = (encoderId: string) =>
				app.ui.executeScript<string>(
					`return document.querySelector('li[data-encoder-id="${encoderId}"] [data-slot="detail"]')?.textContent.trim() ?? '';`
				);

			// Clicks the button titled `title` of a card, or of the window when there is no card.
			const press = (title: string, encoderId?: string) =>
				app.ui.executeScript<boolean>(
					`const [title, encoderId] = arguments;
					const scope = encoderId ? document.querySelector('li[data-encoder-id="' + encoderId + '"]') : document;
					const button = [...scope.querySelectorAll('button')].find((candidate) => candidate.title === title);
					button?.click();
					return Boolean(button);`,
					title,
					encoderId
				);

			const expectNothingMoved = async (what: string) => {
				assert.deepEqual(moved(baseline, await measure(app)), [], what);
				assert.deepEqual(await cardPartsCutOff(app), [], `${what}: part of a card is cut off`);
			};

			before(
				async () => {
					app = await startApp({
						environment: {
							STREAMLINE_AUDIO_BACKEND: 'null',
							DBUS_SESSION_BUS_ADDRESS: 'unix:path=/nonexistent'
						}
					});
					await waitUntil(
						'the shell',
						async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
						SHELL_TIMEOUT_MS
					);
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
									{
										id: 'encoders-1',
										moduleId: 'streamline.encoders',
										title: 'Encoders',
										x: 20,
										y: 40,
										width: size.width,
										height: size.height,
										zIndex: 1,
										minimized: false,
										settingsJson: '{}'
									}
								]
							}
						}
					});
					for (const [index, encoder] of ENCODERS.entries()) {
						const identity = { encoderId: encoder.id, secretRef: `encoder:${encoder.id}` };
						await app.inspect.call('rpc', {
							command: 'encoder_save',
							args: {
								encoder: {
									name: ['A', 'B', 'C', 'D'][index],
									encoderId: encoder.id,
									bitrateKbps: 128,
									sampleRate: 48_000,
									channels: 2,
									host: icecast.host,
									port: encoder.id === 'held' ? proxy.port : icecast.port,
									tls: false,
									mount: encoder.mount,
									username: null,
									passwordRef: identity.secretRef,
									publicListing: false,
									streamName: null,
									description: null,
									genre: null,
									url: null
								}
							}
						});
						await storePassword(app.inspect, encoder.password(icecast), identity);
					}
					await app.ui.reload();
					await waitUntil(
						'the four encoders',
						async () =>
							app.ui.executeScript<boolean>(
								`return document.querySelectorAll('li[data-encoder-id]').length === 4;`
							),
						SHELL_TIMEOUT_MS
					);
					baseline = await measure(app);
				},
				{ timeout: 120_000 }
			);

			after(async () => {
				await app?.stop();
			});

			it(
				'moves nothing when an encoder goes live, finds its mount taken, is refused and stops',
				{ timeout: 3 * ANSWER_TIMEOUT_MS },
				async () => {
					await expectNothingMoved('before anything runs');
					for (const { id } of ENCODERS) assert.match(await detailText(id), FORMAT);

					const [main, taken, denied] = ENCODERS;
					assert.ok(await press('Start', main.id));
					await waitUntil(
						'the first encoder to go live',
						async () => (await cardState(main.id)) === 'live',
						ANSWER_TIMEOUT_MS
					);
					await waitUntil(
						'the mount on the server',
						() => mountIsLive(icecast, MOUNT),
						STREAM_TIMEOUT_MS
					);
					assert.match(await detailText(main.id), COUNTS);
					assert.equal(await liveBadgeCutOff(app), null, 'with an encoder live');
					await expectNothingMoved('with an encoder live');

					assert.ok(await press('Start', taken.id));
					await waitUntil(
						'the second encoder to find the mount taken',
						async () => (await cardState(taken.id)) === 'reconnecting',
						ANSWER_TIMEOUT_MS
					);
					await waitUntil(
						'its message',
						async () => (await detailText(taken.id)) === 'Another source is already on this mount.'
					);
					await expectNothingMoved('with an encoder that finds its mount taken');

					assert.ok(await press('Start', denied.id));
					await waitUntil(
						'the third encoder to be refused',
						async () => (await cardState(denied.id)) === 'failed',
						ANSWER_TIMEOUT_MS
					);
					assert.equal(
						await detailText(denied.id),
						'The server refused the user name or password.'
					);
					await expectNothingMoved('with an encoder that is refused');

					assert.ok(await press('Stop', taken.id));
					await waitUntil(
						'the second encoder to stop',
						async () => (await cardState(taken.id)) === 'stopped'
					);
					assert.match(await detailText(taken.id), FORMAT);
					await expectNothingMoved('after an encoder stops');
				}
			);

			// Not `Session.text`: WebDriver does not read the text of a line-clamped paragraph.
			const dialogMessage = () =>
				app.ui.executeScript<string>(
					`return document.querySelector('[role="dialog"] [data-slot="message"]').textContent.trim();`
				);

			it('moves nothing in the dialog of a running encoder when it stops', async () => {
				const [main] = ENCODERS;
				assert.ok(await press('Edit', main.id));
				await waitUntil('the dialog', async () =>
					app.ui.executeScript<boolean>(
						`return Boolean(document.querySelector('[role="dialog"]'));`
					)
				);
				await dialogsArePlaced(app.ui);
				const withNote = await measure(app);
				assert.match(await dialogMessage(), /This encoder is running\./);

				assert.ok(await press('Stop', main.id));
				await waitUntil(
					'the encoder to stop',
					async () => (await cardState(main.id)) === 'stopped'
				);
				await waitUntil('the note to go', async () => (await dialogMessage()) === '');

				assert.deepEqual(
					moved(
						Object.fromEntries(
							Object.entries(withNote).filter(([key]) => key.startsWith('dialog '))
						),
						await measure(app)
					),
					[]
				);
			});

			it(
				'moves nothing when a stream that was live finds that the server still holds its old connection',
				{ timeout: 3 * ANSWER_TIMEOUT_MS },
				async () => {
					const held = ENCODERS[3];
					assert.ok(await press('Start', held.id));
					await waitUntil(
						'the encoder to go live',
						async () => (await cardState(held.id)) === 'live',
						ANSWER_TIMEOUT_MS
					);
					await waitUntil(
						'the mount on the server',
						() => mountIsLive(icecast, HELD_MOUNT),
						STREAM_TIMEOUT_MS
					);
					await expectNothingMoved('with the encoder live');

					proxy.cutApp();
					await waitUntil(
						'its message',
						async () =>
							(await detailText(held.id)) ===
							'The server still holds the old connection. Trying again.',
						ANSWER_TIMEOUT_MS
					);
					assert.equal(await cardState(held.id), 'reconnecting');
					await expectNothingMoved('with the server holding the old connection');

					proxy.releaseServer();
					await waitUntil(
						'the encoder to be live again',
						async () => (await cardState(held.id)) === 'live',
						ANSWER_TIMEOUT_MS
					);
					assert.match(await detailText(held.id), COUNTS);
					await expectNothingMoved('with the encoder live again');
					assert.ok(await press('Stop', held.id));
					await waitUntil(
						'the encoder to stop',
						async () => (await cardState(held.id)) === 'stopped'
					);
				}
			);
		});
	}
});
