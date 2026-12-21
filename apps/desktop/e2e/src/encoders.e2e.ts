import assert from 'node:assert/strict';
import { after, before, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { describeWithIcecast, Listener, mountIsLive } from './icecast.ts';
import { uniqueMount } from './stream.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const STREAM_TIMEOUT_MS = 20_000;
/**
 * The test server takes 2 sources, and the other streaming suites run next to this one. A full
 * server is retried with a backoff of up to 30 s, so an answer can wait for one of them to end.
 */
const ANSWER_TIMEOUT_MS = 120_000;
const MOUNT = uniqueMount('encoders');
const EDITED_MOUNT = uniqueMount('encoders-edited');
const AUTH_MOUNT = uniqueMount('encoders-auth');
const CARD = 'li[data-encoder-id]';
/** The time and a size that is not zero, in any unit and with a thousands separator: 512 B, 1,000 KB, 1 MB. WebDriver puts no space between the items of the line, so no word boundary after the unit. */
const DATA_SHOWN = /Time\s*\d\d:\d\d:\d\d\s*Data\s*[1-9][\d.,]*\s(?:B|KB|MB|GB)/;

await describeWithIcecast('the encoders module', (icecast) => {
	let app: RunningApp;

	// Clicks the button whose text or title is `label`, in the top-most dialog when one is open.
	const press = (label: string) =>
		app.ui.executeScript<boolean>(
			`const [label] = arguments;
			const dialogs = document.querySelectorAll('[role="dialog"]');
			const scope = dialogs.length ? dialogs[dialogs.length - 1] : document;
			const button = [...scope.querySelectorAll('button')].find(
				(candidate) =>
					candidate.title === label ||
					candidate.textContent.trim() === label ||
					candidate.firstElementChild?.textContent.trim() === label
			);
			button?.click();
			return Boolean(button);`,
			label
		);

	// Types into the input of the form field labelled `label`, as an input event.
	const fill = async (label: string, value: string) => {
		const filled = await app.ui.executeScript<boolean>(
			`const [label, value] = arguments;
			const field = [...document.querySelectorAll('[role="dialog"] label')].find(
				(candidate) => candidate.firstElementChild?.textContent.trim() === label
			);
			const input = field?.querySelector('input');
			if (!input) return false;
			input.value = value;
			input.dispatchEvent(new Event('input', { bubbles: true }));
			return true;`,
			label,
			value
		);
		assert.ok(filled, `no field labelled ${label}`);
	};

	const cardState = () =>
		app.ui.executeScript<string | null>(
			`return document.querySelector('${CARD}')?.dataset.state ?? null;`
		);

	const saveWithPassword = async (password: string) => {
		await fill('Password', password);
		assert.ok(await press('Save'));
		await waitUntil('the modal to close, after the keychain question if there is one', async () => {
			await press("Don't save");
			return app.ui.executeScript<boolean>(`return !document.querySelector('[role="dialog"]');`);
		});
	};

	// There is no keychain here, so the first password makes the app ask where it goes. Cancelling
	// keeps the password in memory for this session.
	const saveAndCancelTheKeychainQuestion = async (password: string) => {
		await fill('Password', password);
		assert.ok(await press('Save'));
		await waitUntil('the keychain question', async () =>
			app.ui.executeScript<boolean>(
				`return document.querySelectorAll('[role="dialog"]').length === 2;`
			)
		);
		assert.ok(await press('Cancel'));
		await waitUntil('the modal to close', async () =>
			app.ui.executeScript<boolean>(`return !document.querySelector('[role="dialog"]');`)
		);
	};

	before(
		async () => {
			// No session bus: the run can't reach the keychain of the user who runs it.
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
								width: 560,
								height: 420,
								zIndex: 1,
								minimized: false,
								settingsJson: '{}'
							}
						]
					}
				}
			});
			await app.ui.executeScript('location.reload();');
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
	});

	it(
		'adds an Icecast MP3 encoder, keeps its password in memory when the keychain question is cancelled, and streams to the test server',
		{ timeout: ANSWER_TIMEOUT_MS + 60_000 },
		async () => {
			await waitUntil('the add button', () => press('Add encoder'), SHELL_TIMEOUT_MS);
			await fill('Name', 'E2E stream');
			await fill('Host', icecast.host);
			await fill('Port', String(icecast.port));
			await fill('Mount', MOUNT);
			await saveAndCancelTheKeychainQuestion(icecast.sourcePassword);
			await waitUntil('the encoder in the list', async () => (await cardState()) === 'off');

			assert.ok(await press('Start'));
			await waitUntil(
				'the encoder to go live',
				async () => (await cardState()) === 'live',
				ANSWER_TIMEOUT_MS
			);
			await waitUntil(
				'the mount on the server',
				() => mountIsLive(icecast, MOUNT),
				STREAM_TIMEOUT_MS
			);
			await waitUntil('the card to show the encoded data', async () =>
				DATA_SHOWN.test(await app.ui.text(CARD))
			);

			assert.ok(await press('Stop'));
			await waitUntil('the encoder to stop', async () => (await cardState()) === 'stopped');
			await waitUntil(
				'the mount to go away',
				async () => !(await mountIsLive(icecast, MOUNT)),
				STREAM_TIMEOUT_MS
			);
		}
	);

	it(
		'restarts a running encoder when it is saved without a change',
		{ timeout: 2 * ANSWER_TIMEOUT_MS + 60_000 },
		async () => {
			assert.ok(await press('Start'));
			await waitUntil(
				'the encoder to go live',
				async () => (await cardState()) === 'live',
				ANSWER_TIMEOUT_MS
			);
			await waitUntil(
				'the mount on the server',
				() => mountIsLive(icecast, MOUNT),
				STREAM_TIMEOUT_MS
			);
			const listener = await Listener.join(icecast, MOUNT);

			try {
				assert.ok(await press('Edit'));
				assert.ok(await press('Save'));

				await waitUntil(
					'Icecast to hang up on the listener of the first stream',
					async () => listener.hasEnded,
					STREAM_TIMEOUT_MS
				);
				await waitUntil(
					'the encoder to be live again',
					async () => (await cardState()) === 'live',
					ANSWER_TIMEOUT_MS
				);
				await waitUntil(
					'the mount to be back on the server',
					() => mountIsLive(icecast, MOUNT),
					STREAM_TIMEOUT_MS
				);
			} finally {
				listener.stop();
			}

			assert.ok(await press('Stop'));
			await waitUntil('the encoder to stop', async () => (await cardState()) === 'stopped');
		}
	);

	it(
		'restarts a running encoder on the edited mount when it is saved',
		{ timeout: 2 * ANSWER_TIMEOUT_MS + 60_000 },
		async () => {
			assert.ok(await press('Start'));
			await waitUntil(
				'the encoder to go live',
				async () => (await cardState()) === 'live',
				ANSWER_TIMEOUT_MS
			);
			await waitUntil(
				'the first mount on the server',
				() => mountIsLive(icecast, MOUNT),
				STREAM_TIMEOUT_MS
			);

			assert.ok(await press('Edit'));
			await fill('Mount', EDITED_MOUNT);
			assert.ok(await press('Save'));

			await waitUntil(
				'the edited mount on the server',
				() => mountIsLive(icecast, EDITED_MOUNT),
				ANSWER_TIMEOUT_MS
			);
			await waitUntil(
				'the first mount to go away',
				async () => !(await mountIsLive(icecast, MOUNT)),
				STREAM_TIMEOUT_MS
			);
			await waitUntil(
				'the encoder to be live again',
				async () => (await cardState()) === 'live',
				STREAM_TIMEOUT_MS
			);

			assert.ok(await press('Stop'));
			await waitUntil('the encoder to stop', async () => (await cardState()) === 'stopped');
		}
	);

	it(
		'shows the auth error for a wrong password and stops retrying',
		{ timeout: ANSWER_TIMEOUT_MS + 60_000 },
		async () => {
			assert.ok(await press('Edit'));
			await fill('Mount', AUTH_MOUNT);
			await saveWithPassword('wrong');

			assert.ok(await press('Start'));
			await waitUntil(
				'the encoder to fail',
				async () => (await cardState()) === 'failed',
				ANSWER_TIMEOUT_MS
			);
			assert.match(await app.ui.text(CARD), /The server refused the user name or password\./);
			await sleep(3_000);

			assert.equal(await cardState(), 'failed');
			assert.ok(!(await mountIsLive(icecast, AUTH_MOUNT)));
		}
	);

	it('deletes the encoder after asking', async () => {
		assert.ok(await press('Delete'));
		assert.ok(await press('Delete'));

		await waitUntil('the empty list', async () =>
			(await app.ui.text('main')).includes('No encoders yet')
		);
	});
});
