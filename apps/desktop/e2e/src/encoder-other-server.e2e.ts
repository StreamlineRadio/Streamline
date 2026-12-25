import assert from 'node:assert/strict';
import { createServer, type AddressInfo, type Server } from 'node:net';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { dialogsArePlaced } from './dialogs.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const STREAM_TIMEOUT_MS = 20_000;
/** Long enough for a stream that was started to have sent its password. */
const NOTHING_SENT_MS = 1_000;
const PASSWORD = 'hackme';
const OTHER_PASSWORD = 'hackme-other';
const NO_PASSWORD = { kind: 'noPassword' };

const inHeader = (password: string) =>
	`authorization: basic ${Buffer.from(`source:${password}`).toString('base64')}`.toLowerCase();

/** A server that takes every source, and keeps the head of each request it got. */
class SourceServer {
	readonly heads: string[] = [];
	readonly #server: Server;

	private constructor() {
		this.#server = createServer((socket) => {
			let received = '';
			socket.on('error', () => socket.destroy());
			socket.on('data', (data) => {
				if (received.includes('\r\n\r\n')) return;
				received += data.toString('latin1');
				if (!received.includes('\r\n\r\n')) return;
				this.heads.push(received.split('\r\n\r\n')[0].toLowerCase());
				socket.write('HTTP/1.1 100 Continue\r\n\r\n');
			});
		});
	}

	static async start(): Promise<SourceServer> {
		const sourceServer = new SourceServer();
		await new Promise<void>((resolve) =>
			sourceServer.#server.listen(0, '127.0.0.1', () => resolve())
		);
		return sourceServer;
	}

	get port(): number {
		return (this.#server.address() as AddressInfo).port;
	}

	stop(): void {
		this.#server.close();
	}
}

describe('an encoder whose server changes', () => {
	let app: RunningApp;
	let own: SourceServer;
	let other: SourceServer;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);

	/** Calls a command as any script in the main window can. Gives what it answers or refuses with. */
	const invoke = (command: string, args: Record<string, unknown>) =>
		run<unknown>(
			`return window.__TAURI_INTERNALS__.invoke(arguments[0], arguments[1]).then(
				(answer) => answer,
				(err) => err
			);`,
			command,
			args
		);

	const encoder = (changes: Record<string, unknown> = {}) => ({
		name: 'Main',
		encoderId: 'main',
		bitrateKbps: 128,
		sampleRate: 48_000,
		channels: 2,
		host: '127.0.0.1',
		port: own.port,
		tls: false,
		mount: '/live',
		username: null,
		publicListing: false,
		streamName: null,
		description: null,
		genre: null,
		url: null,
		...changes
	});

	const start = () => invoke('encoder_start', { encoderId: 'main', entered: null });

	const stop = () => invoke('encoder_stop', { encoderId: 'main' });

	/** Stores the password for the encoder on its own server, without TLS. */
	const storePassword = () =>
		invoke('secret_keep_in_memory', {
			encoderId: 'main',
			server: { host: '127.0.0.1', port: own.port, tls: false },
			password: PASSWORD
		});

	const press = async (label: string) => {
		await waitUntil(`the ${label} button`, () =>
			run<boolean>(
				`const dialogs = document.querySelectorAll('[role="dialog"]');
				const scope = dialogs.length ? dialogs[dialogs.length - 1] : document;
				const button = [...scope.querySelectorAll('button')].find(
					(candidate) =>
						candidate.title === arguments[0] ||
						candidate.textContent.trim() === arguments[0] ||
						candidate.firstElementChild?.textContent.trim() === arguments[0]
				);
				button?.click();
				return Boolean(button);`,
				label
			)
		);
	};

	/** The input of the field labelled `arguments[0]` in the dialog. */
	const FIELD = `[...document.querySelectorAll('[role="dialog"] label')]
		.find((label) => label.firstElementChild?.firstElementChild?.textContent.trim() === arguments[0])
		.querySelector('input')`;

	const fill = (label: string, value: string) =>
		run(
			`const input = ${FIELD};
			input.value = arguments[1];
			input.dispatchEvent(new Event('input', { bubbles: true }));
			return null;`,
			label,
			value
		);

	const passwordPlaceholder = () => run<string>(`return ${FIELD}.placeholder;`, 'Password');

	const dialogText = () =>
		run<string>(`return document.querySelector('[role="dialog"]')?.textContent ?? '';`);

	before(
		async () => {
			own = await SourceServer.start();
			other = await SourceServer.start();
			app = await startApp({
				environment: {
					STREAMLINE_AUDIO_BACKEND: 'null',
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
			await invoke('layout_save', {
				layout: {
					id: 'e2e',
					name: 'E2E',
					isActive: true,
					createdAt: 0,
					updatedAt: 0,
					instances: [
						{
							id: 'encoders',
							moduleId: 'streamline.encoders',
							title: 'Encoders',
							x: 20,
							y: 20,
							width: 560,
							height: 420,
							zIndex: 1,
							minimized: false,
							settingsJson: '{}'
						}
					]
				}
			});
			await invoke('encoder_save', { encoder: encoder() });
			await storePassword();
			await app.ui.reload();
			await waitUntil(
				'the encoder',
				() => run<boolean>(`return document.querySelector('li[data-encoder-id="main"]') !== null;`),
				SHELL_TIMEOUT_MS
			);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		own?.stop();
		other?.stop();
	});

	it('gets no password when a script saves another server and starts it', async () => {
		assert.equal(await start(), true);
		await waitUntil('the stream', async () => own.heads.length === 1, STREAM_TIMEOUT_MS);
		assert.ok(own.heads[0].includes(inHeader(PASSWORD)));

		for (const changes of [
			{ port: other.port },
			{ port: other.port, passwordRef: 'encoder:main' },
			{ host: 'localhost' }
		]) {
			await invoke('encoder_save', { encoder: encoder(changes) });
			assert.deepEqual(await start(), NO_PASSWORD, JSON.stringify(changes));
		}
		const config = encoder({ port: other.port, passwordRef: 'encoder:main' });
		assert.notEqual(await invoke('encoder_start', { config, entered: null }), true);

		await new Promise((resolve) => setTimeout(resolve, NOTHING_SENT_MS));
		assert.deepEqual(other.heads, []);
		assert.equal(own.heads.length, 1);
	});

	it('still has its password once it is back on its own server', async () => {
		await invoke('encoder_save', { encoder: encoder() });

		assert.equal(await start(), true);

		await waitUntil('the stream', async () => own.heads.length === 2, STREAM_TIMEOUT_MS);
		assert.ok(own.heads[1].includes(inHeader(PASSWORD)));
		await stop();
	});

	it('lets the window drop a yes, and has nothing to drop when it gave none', async () => {
		assert.equal(await invoke('secret_cancel_use_for_server', { encoderId: 'main' }), null);

		const unknown = await invoke('secret_cancel_use_for_server', { encoderId: 'nobody' });

		assert.equal((unknown as { kind: string }).kind, 'invalid');
	});

	it('keeps its password when TLS goes on, and does not send it in the clear once TLS is off again', async () => {
		await invoke('encoder_save', { encoder: encoder({ tls: true }) });

		assert.equal(await start(), true);

		await stop();
		const ownHeads = own.heads.length;
		await invoke('encoder_save', { encoder: encoder() });
		assert.deepEqual(await start(), NO_PASSWORD);
		await new Promise((resolve) => setTimeout(resolve, NOTHING_SENT_MS));
		assert.equal(own.heads.length, ownHeads);
		assert.deepEqual(other.heads, []);
		await storePassword();
	});

	/** Where the parts of the dialog sit, measured from the first, so that a scroll is no move. */
	const places = () =>
		run<string[]>(`const dialog = document.querySelector('[role="dialog"]');
			const found = [...dialog.querySelectorAll('label, input, select, button')].filter(
				(element) => !element.closest('[data-slot="stored-password"]')
			);
			const first = found[0].getBoundingClientRect();
			return found.map((element) => {
				const { x, y, width, height } = element.getBoundingClientRect();
				return [x - first.x, y - first.y, width, height].map(Math.round).join(' ');
			});`);

	/** The button of the stored password, as it sits in the dialog. Null when it is not there. */
	const storedPasswordButton = () =>
		run<{ text: string; insideDialog: boolean; overControls: string[] } | null>(
			`const dialog = document.querySelector('[role="dialog"]');
			const button = dialog.querySelector('[data-slot="stored-password"] button');
			if (!button) return null;
			const rect = button.getBoundingClientRect();
			const edges = dialog.getBoundingClientRect();
			const over = [...dialog.querySelectorAll('input, select, button')]
				.filter((control) => control !== button)
				.filter((control) => {
					const other = control.getBoundingClientRect();
					return (
						Math.min(rect.right, other.right) - Math.max(rect.left, other.left) > 0.5 &&
						Math.min(rect.bottom, other.bottom) - Math.max(rect.top, other.top) > 0.5
					);
				})
				.map((control) => control.tagName + ' ' + (control.title || control.textContent.trim()));
			return {
				text: button.textContent.trim(),
				insideDialog:
					rect.left >= edges.left && rect.right <= edges.right && rect.top >= edges.top && rect.bottom <= edges.bottom,
				overControls: over
			};`
		);

	it('saves without a password once the server changes, and the start asks for it', async () => {
		await press('Edit');
		await dialogsArePlaced(app.ui);
		await waitUntil(
			'the host to say where the password is stored for',
			async () => (await passwordPlaceholder()) === 'Leave empty to keep it'
		);
		assert.equal(await storedPasswordButton(), null);
		const before = await places();

		await fill('Port', String(other.port));
		assert.equal(await passwordPlaceholder(), 'Empty: asked at the start');
		assert.deepEqual(await storedPasswordButton(), {
			text: 'Use the stored password for this server too',
			insideDialog: true,
			overControls: []
		});
		assert.deepEqual(await places(), before, 'the button moved nothing');
		await fill('Port', String(own.port));
		assert.equal(await storedPasswordButton(), null);
		assert.deepEqual(await places(), before, 'the button took its room along');
		await fill('Port', String(other.port));
		// The button is never pressed here: it opens a message of the system, and no test shows one.
		await press('Save');
		await waitUntil('the dialog to close', async () => (await dialogText()) === '');
		assert.deepEqual(await invoke('secret_server', { encoderId: 'main' }), {
			host: '127.0.0.1',
			port: own.port,
			tls: false
		});

		await press('Start');
		await waitUntil('the password question', async () =>
			(await dialogText()).includes(`http://127.0.0.1:${other.port}`)
		);
		await fill('Password', OTHER_PASSWORD);
		await press('Start');

		await waitUntil('the stream', async () => other.heads.length === 1, STREAM_TIMEOUT_MS);
		assert.ok(other.heads[0].includes(inHeader(OTHER_PASSWORD)));
		assert.ok(!other.heads[0].includes(inHeader(PASSWORD)));
		await stop();
	});

	it('names the server it asks the password of, and asks again when that changes meanwhile', async () => {
		await invoke('encoder_save', { encoder: encoder({ mount: '/other' }) });
		await invoke('secret_delete', { encoderId: 'main' });
		await press('Start');
		await waitUntil('the question', async () =>
			(await dialogText()).includes(`http://127.0.0.1:${own.port}`)
		);
		await invoke('encoder_save', { encoder: encoder({ port: other.port }) });
		const ownHeads = own.heads.length;
		const otherHeads = other.heads.length;

		await fill('Password', PASSWORD);
		await press('Start');

		await waitUntil('the new server in the question', async () => {
			const text = await dialogText();
			return (
				text.includes('The server changed. Enter its password.') &&
				text.includes(`http://127.0.0.1:${other.port}`)
			);
		});
		assert.equal(await run<string>(`return ${FIELD}.value;`, 'Password'), '');
		await new Promise((resolve) => setTimeout(resolve, NOTHING_SENT_MS));
		assert.equal(own.heads.length, ownHeads);
		assert.equal(other.heads.length, otherHeads);
	});
});
