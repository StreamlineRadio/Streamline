import assert from 'node:assert/strict';
import { createServer, type AddressInfo } from 'node:net';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { dialogsOf } from './dialogs.ts';
import { measure, moved, type Rects } from './encoders-window.ts';
import { storePassword } from './stream.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const RECONNECT_TIMEOUT_MS = 30_000;
const ENCODERS_WINDOWS = ['singleton-encoders-a', 'singleton-encoders-b'];
const OUTPUT_WINDOWS = ['singleton-output-a', 'singleton-output-b'];

const moduleWindow = (
	id: string,
	moduleId: string,
	title: string,
	place: { x: number; y: number; width: number; height: number }
) => ({ id, moduleId, title, ...place, zIndex: 1, minimized: false, settingsJson: '{}' });

/** A port nothing listens on, so that a stream to it is refused at once. */
const closedPort = async (): Promise<number> => {
	const server = createServer();
	await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
	const { port } = server.address() as AddressInfo;
	await new Promise((resolve) => server.close(resolve));
	return port;
};

/** Every element of a window, by its path in it, with where it is. */
const MEASURE_WINDOW = `
	const found = {};
	const walk = (element, path) => {
		const { x, y, width, height } = element.getBoundingClientRect();
		found[element.tagName.toLowerCase() + ' ' + path.join('.')] = { x, y, width, height };
		[...element.children].forEach((child, index) => walk(child, [...path, index]));
	};
	walk(document.querySelector('[data-window-id="' + arguments[0] + '"]'), [0]);
	return found;
`;

interface Places {
	encoders: Rects[];
	outputs: Rects[];
}

/** All Encoders windows, and all Local Output windows, show the same, and a change in one shows in the others. */
describe('two Encoders windows and two Local Output windows in the app', () => {
	let app: RunningApp;
	let port: number;

	const inWindow = (windowId: string, selector: string) =>
		`[data-window-id="${windowId}"] ${selector}`;

	const cardNames = (windowId: string) =>
		app.ui.executeScript<string[]>(
			`return [...document.querySelectorAll(arguments[0])].map((name) => name.textContent.trim());`,
			inWindow(windowId, 'li[data-encoder-id] .font-semibold')
		);

	const cardState = (windowId: string, encoderId: string) =>
		app.ui.executeScript<string | null>(
			`return document.querySelector(arguments[0])?.dataset.state ?? null;`,
			inWindow(windowId, `li[data-encoder-id="${encoderId}"]`)
		);

	const cardDetail = (windowId: string, encoderId: string) =>
		app.ui.executeScript<string>(
			`return document.querySelector(arguments[0])?.textContent.trim() ?? '';`,
			inWindow(windowId, `li[data-encoder-id="${encoderId}"] [data-slot="detail"]`)
		);

	const hasDialog = (windowId: string) =>
		app.ui.executeScript<boolean>(
			`return document.querySelector(arguments[0]) !== null;`,
			dialogsOf(windowId)
		);

	/** Clicks the button titled or labelled `label` of a card, in the top-most dialog of the window, or in the window. */
	const press = (windowId: string, label: string, encoderId?: string) =>
		app.ui.executeScript<boolean>(
			`const [windowId, label, encoderId, dialogsOfWindow] = arguments;
			const section = document.querySelector('[data-window-id="' + windowId + '"]');
			const dialogs = document.querySelectorAll(dialogsOfWindow);
			const scope = dialogs.length
				? dialogs[dialogs.length - 1]
				: encoderId
					? section.querySelector('li[data-encoder-id="' + encoderId + '"]')
					: section;
			const button = [...scope.querySelectorAll('button')].find(
				(candidate) =>
					candidate.title === label ||
					candidate.textContent.trim() === label ||
					candidate.firstElementChild?.textContent.trim() === label
			);
			button?.click();
			return Boolean(button);`,
			windowId,
			label,
			encoderId,
			dialogsOf(windowId)
		);

	const fill = async (windowId: string, label: string, value: string) => {
		const filled = await app.ui.executeScript<boolean>(
			`const [labels, label, value] = arguments;
			const field = [...document.querySelectorAll(labels)].find(
				(candidate) => candidate.firstElementChild?.textContent.trim() === label
			);
			const input = field?.querySelector('input');
			if (!input) return false;
			input.value = value;
			input.dispatchEvent(new Event('input', { bubbles: true }));
			return true;`,
			`${dialogsOf(windowId)} label`,
			label,
			value
		);
		assert.ok(filled, `no field labelled ${label} in ${windowId}`);
	};

	const outputText = (windowId: string, testId: string) =>
		app.ui.executeScript<string>(
			`return document.querySelector(arguments[0])?.textContent.trim() ?? '';`,
			inWindow(windowId, `[data-testid="${testId}"]`)
		);

	const deviceList = (windowId: string) =>
		app.ui.executeScript<{ disabled: boolean; options: string[] }>(
			`const list = document.querySelector(arguments[0]);
			return { disabled: list.disabled, options: [...list.options].map((option) => option.textContent.trim()) };`,
			inWindow(windowId, 'select')
		);

	const places = async (): Promise<Places> => ({
		encoders: await Promise.all(ENCODERS_WINDOWS.map((windowId) => measure(app, windowId))),
		outputs: await Promise.all(
			OUTPUT_WINDOWS.map((windowId) => app.ui.executeScript<Rects>(MEASURE_WINDOW, windowId))
		)
	});

	/**
	 * Nothing of any window is where it was or the size it was, apart from the dialog that was
	 * opened and the parts whose key starts with one of `except`, which the change is about.
	 */
	const expectNothingMoved = async (before: Places, what: string, except: string[] = []) => {
		const after = await places();
		const kept = (rects: Rects): Rects =>
			Object.fromEntries(
				Object.entries(rects).filter(([key]) => !except.some((prefix) => key.startsWith(prefix)))
			);
		for (const [index, windowId] of ENCODERS_WINDOWS.entries()) {
			assert.deepEqual(
				moved(kept(before.encoders[index]), after.encoders[index]),
				[],
				`${what}: ${windowId}`
			);
		}
		for (const [index, windowId] of OUTPUT_WINDOWS.entries()) {
			assert.deepEqual(
				moved(before.outputs[index], after.outputs[index]),
				[],
				`${what}: ${windowId}`
			);
		}
	};

	const inBoth = async (what: string, probe: (windowId: string) => Promise<boolean>) => {
		await waitUntil(`${what} in the first Encoders window`, () => probe(ENCODERS_WINDOWS[0]));
		await waitUntil(`${what} in the second Encoders window`, () => probe(ENCODERS_WINDOWS[1]));
	};

	before(
		async () => {
			port = await closedPort();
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
						id: 'singletons',
						name: 'Singletons',
						isActive: true,
						createdAt: 0,
						updatedAt: 0,
						instances: [
							moduleWindow(ENCODERS_WINDOWS[0], 'streamline.encoders', 'A', {
								x: 10,
								y: 10,
								width: 560,
								height: 330
							}),
							moduleWindow(ENCODERS_WINDOWS[1], 'streamline.encoders', 'B', {
								x: 600,
								y: 10,
								width: 560,
								height: 330
							}),
							moduleWindow(OUTPUT_WINDOWS[0], 'streamline.local-output', 'A', {
								x: 10,
								y: 370,
								width: 400,
								height: 170
							}),
							moduleWindow(OUTPUT_WINDOWS[1], 'streamline.local-output', 'B', {
								x: 600,
								y: 370,
								width: 400,
								height: 170
							})
						]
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
						host: '127.0.0.1',
						port,
						tls: false,
						mount: '/singletons',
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
			await storePassword(app.inspect, 'hackme', { encoderId: 'main', secretRef: 'encoder:main' });
			await app.ui.reload();
			await waitUntil(
				'the four windows and the encoder in both Encoders windows',
				async () =>
					app.ui.executeScript<boolean>(
						`return document.querySelectorAll('[data-window-id]').length === 4 &&
							document.querySelectorAll('li[data-encoder-id="main"]').length === 2;`
					),
				SHELL_TIMEOUT_MS
			);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
	});

	it('shows the same encoders in both Encoders windows, and the same output in both Local Output windows', async () => {
		assert.deepEqual(await cardNames(ENCODERS_WINDOWS[0]), ['Main']);
		assert.deepEqual(await cardNames(ENCODERS_WINDOWS[1]), ['Main']);
		assert.deepEqual(await deviceList(OUTPUT_WINDOWS[0]), {
			disabled: true,
			options: ['No output device']
		});
		assert.deepEqual(await deviceList(OUTPUT_WINDOWS[1]), await deviceList(OUTPUT_WINDOWS[0]));
		assert.equal(
			await outputText(OUTPUT_WINDOWS[1], 'local-output-status'),
			await outputText(OUTPUT_WINDOWS[0], 'local-output-status')
		);
	});

	it('shows an encoder that starts in one window as running in the other, and stops from there', async () => {
		const before = await places();

		assert.ok(await press(ENCODERS_WINDOWS[0], 'Start', 'main'));
		for (const windowId of ENCODERS_WINDOWS) {
			await waitUntil(
				`the encoder to be reconnecting in ${windowId}`,
				async () => (await cardState(windowId, 'main')) === 'reconnecting',
				RECONNECT_TIMEOUT_MS
			);
		}
		await waitUntil(
			'its message in both windows',
			async () =>
				(await cardDetail(ENCODERS_WINDOWS[0], 'main')) === "Can't reach the server." &&
				(await cardDetail(ENCODERS_WINDOWS[1], 'main')) === "Can't reach the server."
		);
		await expectNothingMoved(before, 'after the encoder started in the first window');

		assert.ok(await press(ENCODERS_WINDOWS[1], 'Stop', 'main'));
		for (const windowId of ENCODERS_WINDOWS) {
			await waitUntil(
				`the encoder to stop in ${windowId}`,
				async () => (await cardState(windowId, 'main')) === 'stopped'
			);
		}
		await expectNothingMoved(before, 'after the encoder stopped from the second window');
	});

	it('opens a dialog in the window it was asked in only, and shows its edit in the other window', async () => {
		const before = await places();

		assert.ok(await press(ENCODERS_WINDOWS[0], 'Edit', 'main'));
		await waitUntil('the dialog', () => hasDialog(ENCODERS_WINDOWS[0]));
		assert.equal(await hasDialog(ENCODERS_WINDOWS[1]), false);
		await expectNothingMoved(before, 'with a dialog open in the first window');

		await fill(ENCODERS_WINDOWS[0], 'Name', 'Renamed');
		assert.ok(await press(ENCODERS_WINDOWS[0], 'Save'));
		await waitUntil('the dialog to close', async () => !(await hasDialog(ENCODERS_WINDOWS[0])));

		await inBoth('the new name', async (windowId) => (await cardNames(windowId))[0] === 'Renamed');
		// The name is what the edit changes, and its text is as wide as it is.
		await expectNothingMoved(before, 'after the edit', ['card main ']);
	});

	it('shows an encoder that one window adds in the other', async () => {
		const before = await places();

		assert.ok(await press(ENCODERS_WINDOWS[0], 'Add encoder'));
		await waitUntil('the dialog', () => hasDialog(ENCODERS_WINDOWS[0]));
		await fill(ENCODERS_WINDOWS[0], 'Name', 'Second');
		await fill(ENCODERS_WINDOWS[0], 'Host', '127.0.0.1');
		await fill(ENCODERS_WINDOWS[0], 'Password', 'hackme');
		assert.ok(await press(ENCODERS_WINDOWS[0], 'Save'));
		// There is no keychain here, so the app asks where the password goes.
		await waitUntil('the dialogs to close, after the keychain question', async () => {
			await press(ENCODERS_WINDOWS[0], "Don't save");
			return !(await hasDialog(ENCODERS_WINDOWS[0]));
		});

		await inBoth('both encoders', async (windowId) => (await cardNames(windowId)).length === 2);
		assert.deepEqual(await cardNames(ENCODERS_WINDOWS[1]), ['Renamed', 'Second']);
		await expectNothingMoved(before, 'after an encoder was added');
	});

	it('removes an encoder that one window deletes from the other', async () => {
		const before = await places();
		const secondId = await app.ui.executeScript<string>(
			`return document.querySelectorAll(arguments[0])[1].dataset.encoderId;`,
			inWindow(ENCODERS_WINDOWS[1], 'li[data-encoder-id]')
		);

		assert.ok(await press(ENCODERS_WINDOWS[1], 'Delete', secondId));
		await waitUntil('the question', () => hasDialog(ENCODERS_WINDOWS[1]));
		assert.equal(await hasDialog(ENCODERS_WINDOWS[0]), false);
		assert.ok(await press(ENCODERS_WINDOWS[1], 'Delete'));

		await inBoth('only the first encoder', async (windowId) => {
			const names = await cardNames(windowId);
			return names.length === 1 && names[0] === 'Renamed';
		});
		await expectNothingMoved(before, 'after an encoder was deleted', [`card ${secondId}`]);
	});

	it('shows a new volume of one Local Output window in the other', async () => {
		const before = await places();

		await app.ui.executeScript(
			`const slider = document.querySelector(arguments[0]);
			slider.value = '0.5';
			slider.dispatchEvent(new Event('input', { bubbles: true }));
			return null;`,
			inWindow(OUTPUT_WINDOWS[0], 'input[aria-label="Volume"]')
		);

		for (const windowId of OUTPUT_WINDOWS) {
			await waitUntil(
				`the volume in ${windowId}`,
				async () => (await outputText(windowId, 'local-output-volume')) === '-6.0 dB'
			);
		}
		assert.equal(
			await app.ui.executeScript<string>(
				`return document.querySelector(arguments[0]).value;`,
				inWindow(OUTPUT_WINDOWS[1], 'input[aria-label="Volume"]')
			),
			'0.5'
		);
		await expectNothingMoved(before, 'after the volume changed');
	});
});
