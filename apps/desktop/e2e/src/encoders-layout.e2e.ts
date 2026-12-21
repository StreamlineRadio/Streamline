import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { describeWithIcecast, mountIsLive, type Icecast } from './icecast.ts';
import { storePassword, uniqueMount } from './stream.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const STREAM_TIMEOUT_MS = 20_000;
/** A full server is retried with a backoff of up to 30 s, so an answer can wait for that. */
const ANSWER_TIMEOUT_MS = 120_000;
const MOUNT = uniqueMount('layout');
const OTHER_MOUNT = uniqueMount('layout-denied');

/** The window sizes: the one the encoders window opens with, and the smallest a window can be. */
const SIZES = [
	{ name: 'its usual size', width: 560, height: 420 },
	{ name: 'the smallest size', width: 200, height: 150 }
];

type Rect = { x: number; y: number; width: number; height: number };
type Rects = Record<string, Rect>;

interface Encoder {
	id: string;
	mount: string;
	password: (icecast: Icecast) => string;
}

/** Names are short on purpose: a name that does not fit is cut by the width of the state next to it. */
const ENCODERS: Encoder[] = [
	{ id: 'main', mount: MOUNT, password: ({ sourcePassword }) => sourcePassword },
	{ id: 'taken', mount: MOUNT, password: ({ sourcePassword }) => sourcePassword },
	{ id: 'denied', mount: OTHER_MOUNT, password: () => 'wrong' }
];

/**
 * What may change by itself, and in which way: the text of a state is longer or shorter, and the
 * badge of the live count is there or not. What is around them stays.
 */
const MAY_CHANGE: Array<{ slot: string; keys: Array<keyof Rect> }> = [
	{ slot: 'state', keys: ['width'] },
	{ slot: 'live-count', keys: ['x', 'y', 'width', 'height'] }
];

/** Every element that is not in a slot or a button, and each slot and button itself, by its path, with where it is. */
const MEASURE = `
	const rectOf = (element) => {
		const { x, y, width, height } = element.getBoundingClientRect();
		return { x, y, width, height };
	};
	const found = {};
	const walk = (prefix, element, path) => {
		const slot = element.dataset.slot;
		found[prefix + ' ' + (slot ? 'slot ' + slot : element.tagName.toLowerCase()) + ' ' + path.join('.')] =
			rectOf(element);
		if (slot || element.tagName === 'BUTTON') return;
		[...element.children].forEach((child, index) => walk(prefix, child, [...path, index]));
	};
	const walkChildren = (prefix, root) =>
		[...root.children].forEach((child, index) => walk(prefix, child, [index]));
	const list = document.querySelector('ul');
	walkChildren('header', list.previousElementSibling);
	for (const card of list.querySelectorAll('li[data-encoder-id]')) {
		found['card ' + card.dataset.encoderId] = rectOf(card);
		walkChildren('card ' + card.dataset.encoderId, card);
	}
	const dialog = document.querySelector('[role="dialog"]');
	if (dialog) walkChildren('dialog', dialog);
	return found;
`;

/** Everything in `before` that is not where it was, or not the size it was, apart from what may change. */
const moved = (before: Rects, after: Rects): string[] =>
	Object.entries(before).flatMap(([key, was]) => {
		const now = after[key];
		if (!now) return [`${key} is gone`];
		const free = MAY_CHANGE.find(({ slot }) => key.includes(` slot ${slot} `))?.keys ?? [];
		const differs = (['x', 'y', 'width', 'height'] as const).filter(
			(side) => !free.includes(side) && now[side] !== was[side]
		);
		return differs.length > 0
			? [`${key}: ${JSON.stringify(was)} became ${JSON.stringify(now)}`]
			: [];
	});

await describeWithIcecast('the encoders window in the real app', (icecast) => {
	for (const size of SIZES) {
		describe(`at ${size.name}, ${size.width} by ${size.height} px`, () => {
			let app: RunningApp;
			let baseline: Rects;

			const measure = () => app.ui.executeScript<Rects>(MEASURE);

			const cardState = (encoderId: string) =>
				app.ui.executeScript<string | null>(
					`return document.querySelector('li[data-encoder-id="${encoderId}"]')?.dataset.state ?? null;`
				);

			const errorText = (encoderId: string) =>
				app.ui.executeScript<string>(
					`return document.querySelector('li[data-encoder-id="${encoderId}"] [data-slot="error"]')?.textContent.trim() ?? '';`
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
				assert.deepEqual(moved(baseline, await measure()), [], what);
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
						async () => (await app.ui.text('h1')) === 'Streamline',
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
									name: ['A', 'B', 'C'][index],
									encoderId: encoder.id,
									bitrateKbps: 128,
									sampleRate: 48_000,
									channels: 2,
									host: icecast.host,
									port: icecast.port,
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
					await app.ui.executeScript('location.reload();');
					await waitUntil(
						'the three encoders',
						async () =>
							app.ui.executeScript<boolean>(
								`return document.querySelectorAll('li[data-encoder-id]').length === 3;`
							),
						SHELL_TIMEOUT_MS
					);
					baseline = await measure();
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
					await expectNothingMoved('with an encoder live');

					assert.ok(await press('Start', taken.id));
					await waitUntil(
						'the second encoder to find the mount taken',
						async () => (await cardState(taken.id)) === 'reconnecting',
						ANSWER_TIMEOUT_MS
					);
					await waitUntil(
						'its message',
						async () => (await errorText(taken.id)) === 'Another source is already on this mount.'
					);
					await expectNothingMoved('with an encoder that finds its mount taken');

					assert.ok(await press('Start', denied.id));
					await waitUntil(
						'the third encoder to be refused',
						async () => (await cardState(denied.id)) === 'failed',
						ANSWER_TIMEOUT_MS
					);
					assert.equal(await errorText(denied.id), 'The server refused the user name or password.');
					await expectNothingMoved('with an encoder that is refused');

					assert.ok(await press('Stop', taken.id));
					await waitUntil(
						'the second encoder to stop',
						async () => (await cardState(taken.id)) === 'stopped'
					);
					assert.equal(await errorText(taken.id), '');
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
				const withNote = await measure();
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
						await measure()
					),
					[]
				);
			});
		});
	}
});
