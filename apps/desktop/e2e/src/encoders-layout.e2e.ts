import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { connect, createServer, type AddressInfo, type Server, type Socket } from 'node:net';
import { after, afterEach, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { dialogsArePlaced } from './dialogs.ts';
import { describeWithIcecast, mountIsLive, type Icecast } from './icecast.ts';
import {
	cardPartsCutOff,
	liveBadgeCutOff,
	measure,
	measureGrown,
	moved,
	type Rects
} from './encoders-window.ts';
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

/** The languages the window runs in: the Dutch texts are longer. */
const LANGUAGES = [
	{ name: 'English', code: 'en', locale: 'en_US.UTF-8' },
	{ name: 'Dutch', code: 'nl', locale: 'nl_NL.UTF-8' }
] as const;

/** The window sizes: the one the encoders window opens with, and the smallest a window can be. */
const SIZES = [
	{ name: 'its usual size', width: 560, height: 420 },
	{ name: 'the smallest size', width: 200, height: 150 }
];

const RUNS = LANGUAGES.flatMap((language) => SIZES.map((size) => ({ language, size })));

/** A message of the encoders module, in a language. */
const textIn = (languageCode: string) => {
	const messages = JSON.parse(
		readFileSync(
			new URL(`../../../../modules/encoders/messages/${languageCode}.json`, import.meta.url),
			'utf8'
		)
	) as Record<string, string>;
	return (key: string): string => {
		const found = messages[`encoders_${key}`];
		if (found === undefined) throw new Error(`no message encoders_${key} in ${languageCode}`);
		return found;
	};
};

interface Encoder {
	id: string;
	name: string;
	mount: string;
	/** Without one, the encoder has no stored password and asks for it at its start. */
	password?: (icecast: Icecast) => string;
}

/** `taken` has a name that fits on no card, at any size. */
const ENCODERS: Encoder[] = [
	{ id: 'main', name: 'A', mount: MOUNT, password: ({ sourcePassword }) => sourcePassword },
	{
		id: 'taken',
		name: 'B, a name that is far too long to fit on a card',
		mount: MOUNT,
		password: ({ sourcePassword }) => sourcePassword
	},
	{ id: 'denied', name: 'C', mount: OTHER_MOUNT, password: () => 'wrong' },
	{ id: 'held', name: 'D', mount: HELD_MOUNT, password: ({ sourcePassword }) => sourcePassword },
	{ id: 'asking', name: 'E', mount: uniqueMount('layout-asking') }
];

/**
 * A proxy to the test server, for the stream of one encoder. The test can hold the encoder in
 * `connecting`, by keeping its connections from the server until `resume`. It can cut the app off
 * from the server and keep the server's side open: the server then still holds the connection, as
 * it does for a stream that timed out.
 */
class Proxy {
	readonly #server: Server;
	readonly #icecast: Icecast;
	readonly #pairs: Array<{ app: Socket; server: Socket }> = [];
	#waiting: Socket[] | undefined;
	port = 0;

	constructor(icecast: Icecast) {
		this.#icecast = icecast;
		this.#server = createServer((app) => {
			app.on('error', () => {});
			if (this.#waiting) this.#waiting.push(app);
			else this.#forward(app);
		});
	}

	#forward(app: Socket): void {
		const server = connect(this.#icecast.port, this.#icecast.host);
		this.#pairs.push({ app, server });
		app.pipe(server);
		server.pipe(app);
		server.on('error', () => {});
	}

	/** Keeps the connections of the app from the server, until `resume`. */
	stall(): void {
		this.#waiting = [];
	}

	/** Lets the connections that waited through to the server, and the ones that come after. */
	resume(): void {
		const waiting = this.#waiting ?? [];
		this.#waiting = undefined;
		for (const app of waiting) if (!app.destroyed) this.#forward(app);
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

	for (const { language, size } of RUNS) {
		describe(`in ${language.name} at ${size.name}, ${size.width} by ${size.height} px`, () => {
			const text = textIn(language.code);
			const FORMAT = new RegExp(`^MP3 · 128 kbps · 48 kHz · ${text('stereo')}$`);
			const COUNTS = new RegExp(
				`^${text('stat_time')}\\s*\\d\\d:\\d\\d:\\d\\d\\s*${text('stat_data')}`
			);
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

			const pressInDialog = (label: string) =>
				app.ui.executeScript<boolean>(
					`const button = [...document.querySelectorAll('[role="dialog"] button')].find(
						(candidate) => candidate.textContent.trim() === arguments[0]
					);
					button?.click();
					return Boolean(button);`,
					label
				);

			const hasDialog = () =>
				app.ui.executeScript<boolean>(`return Boolean(document.querySelector('[role="dialog"]'));`);

			const dialogParts = (rects: Rects): Rects =>
				Object.fromEntries(Object.entries(rects).filter(([key]) => key.startsWith('dialog ')));

			const expectNothingMoved = async (what: string) => {
				assert.deepEqual(moved(baseline, await measure(app)), [], what);
				assert.deepEqual(await cardPartsCutOff(app), [], `${what}: part of a card is cut off`);
				const grown = await measureGrown(app);
				assert.deepEqual(moved(baseline, grown.found), [], `${what}, with the longest values`);
				assert.deepEqual(grown.wrapped, [], `${what}, with the longest values: on two lines`);
			};

			before(
				async () => {
					app = await startApp({
						environment: {
							STREAMLINE_AUDIO_BACKEND: 'null',
							DBUS_SESSION_BUS_ADDRESS: 'unix:path=/nonexistent',
							LANGUAGE: language.code,
							LANG: language.locale,
							LC_ALL: language.locale
						}
					});
					await waitUntil(
						'the shell',
						async () => (await app.ui.text('[role="menubar"]')).length > 0,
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
					for (const encoder of ENCODERS) {
						const port = encoder.id === 'held' ? proxy.port : icecast.port;
						await app.inspect.call('rpc', {
							command: 'encoder_save',
							args: {
								encoder: {
									name: encoder.name,
									encoderId: encoder.id,
									bitrateKbps: 128,
									sampleRate: 48_000,
									channels: 2,
									host: icecast.host,
									port,
									tls: false,
									mount: encoder.mount,
									username: null,
									publicListing: false,
									streamName: null,
									description: null,
									genre: null,
									url: null
								}
							}
						});
						if (encoder.password) {
							await storePassword(
								app.inspect,
								{ host: icecast.host, port },
								encoder.password(icecast),
								encoder.id
							);
						}
					}
					await app.ui.reload();
					await waitUntil(
						'the encoders',
						async () =>
							app.ui.executeScript<boolean>(
								`return document.querySelectorAll('li[data-encoder-id]').length === ${ENCODERS.length};`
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

			// A test that fails with a dialog open must not fail the ones after it.
			afterEach(async () => {
				if (await hasDialog()) {
					await pressInDialog(text('cancel'));
					await waitUntil('the dialog to close', async () => !(await hasDialog()));
				}
			});

			it(
				'moves nothing when an encoder goes live, finds its mount taken, is refused and stops',
				{ timeout: 3 * ANSWER_TIMEOUT_MS },
				async () => {
					await expectNothingMoved('before anything runs');
					for (const { id } of ENCODERS) assert.match(await detailText(id), FORMAT);

					const [main, taken, denied] = ENCODERS;
					assert.ok(await press(text('start'), main.id));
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

					assert.ok(await press(text('start'), taken.id));
					await waitUntil(
						'the second encoder to find the mount taken',
						async () => (await cardState(taken.id)) === 'reconnecting',
						ANSWER_TIMEOUT_MS
					);
					await waitUntil(
						'its message',
						async () => (await detailText(taken.id)) === text('failure_mount_in_use')
					);
					await expectNothingMoved('with an encoder that finds its mount taken');

					assert.ok(await press(text('start'), denied.id));
					await waitUntil(
						'the third encoder to be refused',
						async () => (await cardState(denied.id)) === 'failed',
						ANSWER_TIMEOUT_MS
					);
					assert.equal(await detailText(denied.id), text('failure_auth'));
					await expectNothingMoved('with an encoder that is refused');

					assert.ok(await press(text('stop'), taken.id));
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

			it('moves nothing in the dialog of a running encoder when its note is long, and when it stops', async () => {
				const [main] = ENCODERS;
				assert.ok(await press(text('edit'), main.id));
				await waitUntil('the dialog', hasDialog);
				await dialogsArePlaced(app.ui);
				const withNote = dialogParts(await measure(app));
				assert.equal(await dialogMessage(), text('modal_running_note'));

				// The longest note there can be: the paragraph is cut to two lines, the row is as high as ever.
				const [slotHeight, noteHeight] = await app.ui.executeScript<[number, number]>(
					`const note = document.querySelector('[role="dialog"] [data-slot="message"] p');
					note.textContent = 'Saving restarts the encoder. '.repeat(40);
					return [
						document.querySelector('[role="dialog"] [data-slot="message"]').getBoundingClientRect().height,
						note.getBoundingClientRect().height
					];`
				);
				assert.ok(
					noteHeight <= slotHeight,
					`the note is ${noteHeight} px in a row of ${slotHeight} px`
				);
				assert.deepEqual(moved(withNote, await measure(app)), [], 'with a long note');

				assert.ok(await press(text('stop'), main.id));
				await waitUntil(
					'the encoder to stop',
					async () => (await cardState(main.id)) === 'stopped'
				);
				await waitUntil('the note to go', async () => (await dialogMessage()) === '');

				assert.deepEqual(moved(withNote, await measure(app)), []);
				assert.ok(await pressInDialog(text('cancel')));
				await waitUntil('the dialog to close', async () => !(await hasDialog()));
			});

			it(
				'moves nothing while an encoder connects, and when a stream that was live finds that the server still holds its old connection',
				{ timeout: 3 * ANSWER_TIMEOUT_MS },
				async () => {
					const held = ENCODERS[3];
					proxy.stall();
					assert.ok(await press(text('start'), held.id));
					await waitUntil(
						'the encoder to be connecting',
						async () => (await cardState(held.id)) === 'connecting'
					);
					await expectNothingMoved('with the encoder connecting');
					proxy.resume();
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
							`${text('failure_old_connection_held')} ${text('failure_trying_again')}`,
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
					assert.ok(await press(text('stop'), held.id));
					await waitUntil(
						'the encoder to stop',
						async () => (await cardState(held.id)) === 'stopped'
					);
				}
			);

			it('moves nothing when an encoder without a password asks for it, and the password is missing', async () => {
				const asking = ENCODERS[4];
				assert.ok(await press(text('start'), asking.id));
				await waitUntil('the question', hasDialog);
				await dialogsArePlaced(app.ui);
				await waitUntil(
					'its message on the card',
					async () => (await detailText(asking.id)) === text('failure_no_password')
				);
				assert.deepEqual(moved(baseline, await measure(app)), [], 'with the question');
				assert.deepEqual(await cardPartsCutOff(app), []);
				const asked = dialogParts(await measure(app));

				assert.ok(await pressInDialog(text('start')));
				await waitUntil(
					'the error',
					async () =>
						(await app.ui.executeScript<string>(
							`return document.querySelector('[role="dialog"] [data-slot="error"]')?.textContent.trim() ?? '';`
						)) === text('error_missing_password')
				);

				assert.deepEqual(moved(asked, await measure(app)), [], 'with the error');
				assert.ok(await pressInDialog(text('cancel')));
				await waitUntil('the question to close', async () => !(await hasDialog()));
				assert.deepEqual(moved(baseline, await measure(app)), [], 'after the question');
			});

			it('moves nothing in the question to delete an encoder when it starts meanwhile', async () => {
				const taken = ENCODERS[1];
				assert.ok(await press(text('delete'), taken.id));
				await waitUntil('the question', hasDialog);
				await dialogsArePlaced(app.ui);
				const asked = dialogParts(await measure(app));
				const note = () =>
					app.ui.executeScript<string>(
						`return document.querySelector('[role="dialog"] [role="status"]').textContent.trim();`
					);
				assert.equal(await note(), '');

				assert.ok(await press(text('start'), taken.id));
				await waitUntil('its note', async () => (await note()) === text('delete_stop_first'));

				assert.deepEqual(moved(asked, await measure(app)), []);
				assert.ok(await pressInDialog(text('cancel')));
				await waitUntil('the question to close', async () => !(await hasDialog()));
				assert.ok(await press(text('stop'), taken.id));
			});
		});
	}
});
