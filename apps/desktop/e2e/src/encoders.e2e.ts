import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { waitUntil } from './wait.ts';

const ENV_FILE = path.resolve(import.meta.dirname, '../../../../dev/.test-servers.env');
const SHELL_TIMEOUT_MS = 30_000;
const STREAM_TIMEOUT_MS = 20_000;
const MOUNT = `/e2e-encoders-${process.pid}`;
const CARD = 'li[data-encoder-id]';

/** The Icecast port from `pnpm test-servers:up`, or undefined when the servers are down. */
const icecastPort = (): number | undefined => {
	const port = existsSync(ENV_FILE)
		? Number(/^ICECAST_PORT=(\d+)$/m.exec(readFileSync(ENV_FILE, 'utf8'))?.[1])
		: NaN;
	if (Number.isInteger(port)) return port;
	assert.notEqual(
		process.env.STREAMLINE_TEST_SERVERS,
		'required',
		'the Icecast test server is not up; start it with `pnpm test-servers:up`'
	);
	return undefined;
};

/** The mounts the Icecast test server lists with a live source. */
const liveMounts = async (port: number): Promise<string[]> => {
	const response = await fetch(`http://127.0.0.1:${port}/status-json.xsl`);
	const { icestats } = (await response.json()) as { icestats: { source?: unknown } };
	const sources = [icestats.source ?? []].flat() as Array<{ listenurl?: string }>;
	return sources.map((source) => new URL(source.listenurl ?? 'http://x/').pathname);
};

const port = icecastPort();

describe('the encoders module', { skip: port === undefined && 'the test servers are down' }, () => {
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
		await waitUntil(
			'the modal to close, after the keychain question if there is one',
			async () =>
				(await press("Don't save")) ||
				(await app.ui.executeScript<boolean>(`return !document.querySelector('[role="dialog"]');`))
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

	it('adds an Icecast MP3 encoder and streams to the test server', async () => {
		await waitUntil('the add button', () => press('Add encoder'), SHELL_TIMEOUT_MS);
		await fill('Name', 'E2E stream');
		await fill('Host', '127.0.0.1');
		await fill('Port', String(port));
		await fill('Mount', MOUNT);
		await saveWithPassword('hackme');
		await waitUntil('the encoder in the list', async () => (await cardState()) === 'off');

		assert.ok(await press('Start'));
		await waitUntil(
			'the encoder to go live',
			async () => (await cardState()) === 'live',
			STREAM_TIMEOUT_MS
		);
		await waitUntil(
			'the mount on the server',
			async () => (await liveMounts(port!)).includes(MOUNT),
			STREAM_TIMEOUT_MS
		);
		assert.match(await app.ui.text(CARD), /Time\s*00:00:\d\d/);

		assert.ok(await press('Stop'));
		await waitUntil('the encoder to stop', async () => (await cardState()) === 'stopped');
		await waitUntil(
			'the mount to go away',
			async () => !(await liveMounts(port!)).includes(MOUNT),
			STREAM_TIMEOUT_MS
		);
	});

	it('shows the auth error for a wrong password and stops retrying', async () => {
		assert.ok(await press('Edit'));
		await saveWithPassword('wrong');

		assert.ok(await press('Start'));
		await waitUntil(
			'the encoder to fail',
			async () => (await cardState()) === 'failed',
			STREAM_TIMEOUT_MS
		);
		assert.match(await app.ui.text(CARD), /The server refused the user name or password\./);
		await sleep(3_000);

		assert.equal(await cardState(), 'failed');
		assert.ok(!(await liveMounts(port!)).includes(MOUNT));
	});

	it('deletes the encoder after asking', async () => {
		assert.ok(await press('Delete'));
		assert.ok(await press('Delete'));

		await waitUntil('the empty list', async () =>
			(await app.ui.text('main')).includes('No encoders yet')
		);
	});
});
