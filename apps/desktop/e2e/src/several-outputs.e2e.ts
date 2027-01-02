import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { dialogsArePlaced, dialogsOf } from './dialogs.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { readStats } from './health.ts';
import { canRunSoundServer, OUTPUT_NAME, SoundServer } from './sound-server.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
/** The app looks for a lost output after 1, 2, 4 and 8 s, and at once when it is in the list again. */
const RETURN_TIMEOUT_MS = 20_000;
/** Longer than the app takes to open a device. */
const OPEN_MS = 1_000;
/** After this the app has looked for a lost output three times, and does so again 7 s later. */
const THREE_LOOKS_MS = 8_000;
/** The app lists the devices every 2 s. */
const LISTED_MS = 5_000;
const FIRST = 'output-first';
const SECOND = 'output-second';
const HEADPHONES = 'streamline-e2e-headphones';
const SPEAKERS_ID = `pipewire:${OUTPUT_NAME}`;
const HEADPHONES_ID = `pipewire:${HEADPHONES}`;
const KEYS = { end: '\uE010', up: '\uE013', right: '\uE014', escape: '\uE00C' };
const SETTINGS = '[data-testid="menu-settings"]';
const CLOCK_ITEM = '[data-testid="menu-settings-audio-clock"]';

/** What a window shows, and where its controls are. */
interface WindowView {
	picked: string;
	status: string;
	volume: string;
	places: { x: number; y: number; width: number; height: number }[];
}

const hasSoundServer = await canRunSoundServer();

/** The devices are the ones of a private sound server, so they play for nobody. */
describe('several Local Outputs', { skip: !hasSoundServer }, () => {
	let soundServer: SoundServer;
	let app: RunningApp;

	const rpc = (command: string, args: object) => app.inspect.call('rpc', { command, args });

	const openDevices = async () => (await readStats(app.inspect)).engine.outputDevices;

	const waitForOpenDevices = (...expected: string[]) =>
		waitUntil(
			`${expected.join(' and ')} to be open, and nothing else`,
			async () => {
				assert.deepEqual(await openDevices(), expected);
				return true;
			},
			RETURN_TIMEOUT_MS
		);

	const windowView = (windowId: string) =>
		app.ui.executeScript<WindowView>(
			`const root = document.querySelector('[data-window-id="' + arguments[0] + '"]');
			const text = (selector) => root.querySelector(selector).textContent.trim();
			return {
				picked: root.querySelector('select').selectedOptions[0].textContent.trim(),
				status: text('[data-testid="local-output-status"]'),
				volume: text('[data-testid="local-output-volume"]'),
				places: [root, ...root.querySelectorAll('*:not(option)')].map((element) => {
					const { x, y, width, height } = element.getBoundingClientRect();
					return { x, y, width, height };
				})
			};`,
			windowId
		);

	const waitForView = (windowId: string, expected: Partial<WindowView>) =>
		waitUntil(
			`${windowId} to show ${JSON.stringify(expected)}`,
			async () => {
				const view = await windowView(windowId);
				assert.deepEqual({ ...view, ...expected }, view);
				return view;
			},
			RETURN_TIMEOUT_MS
		);

	const pick = (windowId: string, deviceId: string) =>
		app.ui.executeScript(
			`const list = document.querySelector('[data-window-id="' + arguments[0] + '"] select');
			list.value = arguments[1];
			list.dispatchEvent(new Event('change', { bubbles: true }));
			return null;`,
			windowId,
			deviceId
		);

	const hasFocus = (selector: string) =>
		app.ui.executeScript<boolean>(
			`return document.activeElement?.closest(arguments[0]) != null;`,
			selector
		);

	const offeredClocks = async () => {
		await app.ui.click(SETTINGS);
		await waitUntil('the focus in the Settings menu', async () => !(await hasFocus(SETTINGS)));
		await app.ui.typeInFocused(KEYS.end);
		await app.ui.typeInFocused(KEYS.up);
		await waitUntil('Audio clock to have the focus', () => hasFocus(CLOCK_ITEM));
		await app.ui.typeInFocused(KEYS.right);
		const clocks = await waitUntil('the clocks', async () => {
			const texts = await app.ui.executeScript<string[]>(
				`return [...document.querySelectorAll('[data-level="sub"] [role="menuitemradio"]')]
					.map((radio) => radio.textContent.trim());`
			);
			return texts.length > 0 && texts;
		});
		await app.ui.typeInFocused(KEYS.escape);
		await app.ui.typeInFocused(KEYS.escape);
		return clocks;
	};

	/** Closes a window that is the only one on this device, so it asks first. */
	const closeOnlyWindowOn = async (device: string, windowId: string) => {
		const buttons = `${dialogsOf(windowId)} button`;
		await app.ui.click(`[data-window-id="${windowId}"] button[title="Close window"]`);
		await waitUntil('the question', () => hasFocus(buttons));
		await dialogsArePlaced(app.ui);
		const warning = await app.ui.text(`${dialogsOf(windowId)} [role="alert"]`);
		assert.match(warning, new RegExp(`only window that plays on ${device}\\.`));
		await app.ui.executeScript(
			`const buttons = [...document.querySelectorAll(arguments[0])];
			buttons.find((button) => button.textContent.trim() === 'Close window').click();
			return null;`,
			buttons
		);
	};

	before(
		async () => {
			soundServer = await SoundServer.start();
			await soundServer.addOutput(HEADPHONES);
			app = await startApp({ environment: soundServer.appEnvironment });
			const outputWindow = (id: string, title: string, x: number) => ({
				id,
				moduleId: 'streamline.local-output',
				title,
				x,
				y: 40,
				width: 420,
				height: 160,
				zIndex: 1,
				minimized: false,
				settingsJson: '{}'
			});
			await rpc('layout_save', {
				layout: {
					id: 'main',
					name: 'Main',
					isActive: true,
					createdAt: 0,
					updatedAt: 0,
					instances: [outputWindow(FIRST, 'A', 20), outputWindow(SECOND, 'B', 460)]
				}
			});
			await app.ui.reload();
			await waitUntil(
				'the first window to play',
				async () => (await windowView(FIRST)).picked === `${OUTPUT_NAME} (default)`,
				SHELL_TIMEOUT_MS
			);
			await ignoreFocusLossOfTheSystem(app);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		await soundServer?.stop();
	});

	it('play on a device each, and the second one waits until it has one', async () => {
		await waitForOpenDevices(SPEAKERS_ID);
		const first = await windowView(FIRST);
		const second = await waitForView(SECOND, {
			picked: 'No output device',
			status: 'Pick a device to play on. The stream keeps going.'
		});

		await pick(SECOND, HEADPHONES_ID);

		await waitForOpenDevices(SPEAKERS_ID, HEADPHONES_ID);
		await waitForView(SECOND, { picked: HEADPHONES, status: '', places: second.places });
		assert.deepEqual(await windowView(FIRST), first);
	});

	it('keep a volume of their own', async () => {
		await rpc('output_set_volume', { windowId: SECOND, volume: 0.5 });

		await waitForView(SECOND, { volume: '-6.0 dB' });
		assert.equal((await windowView(FIRST)).volume, '0.0 dB');
	});

	it('only the one whose device goes says so, and it plays again when the device is back', async () => {
		const first = await windowView(FIRST);
		const second = await windowView(SECOND);
		const { blocks } = (await readStats(app.inspect)).engine;

		await soundServer.remove(HEADPHONES);

		await waitForOpenDevices(SPEAKERS_ID);
		await waitForView(SECOND, { picked: `${HEADPHONES} (missing)`, places: second.places });
		assert.notEqual((await windowView(SECOND)).status, '');
		assert.deepEqual(await windowView(FIRST), first);
		await waitUntil(
			'the engine to go on',
			async () => Number((await readStats(app.inspect)).engine.blocks) > Number(blocks) + 100
		);

		await sleep(THREE_LOOKS_MS);
		await soundServer.addOutput(HEADPHONES);
		const addedAt = performance.now();

		await waitForOpenDevices(SPEAKERS_ID, HEADPHONES_ID);
		const waitedMs = performance.now() - addedAt;
		assert.ok(waitedMs < LISTED_MS, `it played after ${waitedMs} ms`);
		await waitForView(SECOND, second);
		assert.deepEqual(await windowView(FIRST), first);
	});

	it('share a device that both picked, and the clock that nobody uses then says so', async () => {
		await rpc('settings_set', { key: 'audio.clock', value: HEADPHONES_ID });
		await waitUntil('the headphones to be the clock', async () => {
			assert.deepEqual(await offeredClocks(), ['Auto', 'Timer', OUTPUT_NAME, HEADPHONES]);
			return (await readStats(app.inspect)).engine.clock === 'device';
		});

		await pick(SECOND, SPEAKERS_ID);

		await waitForOpenDevices(SPEAKERS_ID);
		for (const windowId of [FIRST, SECOND]) {
			await waitForView(windowId, { picked: `${OUTPUT_NAME} (default)`, status: '' });
		}
		await waitUntil('the headphones to be not in use', async () => {
			assert.deepEqual(await offeredClocks(), [
				'Auto',
				'Timer',
				OUTPUT_NAME,
				`${HEADPHONES} (not in use)`
			]);
			return true;
		});
		await rpc('settings_set', { key: 'audio.clock', value: 'auto' });
	});

	it('close their device with the last window on it, after a warning', async () => {
		await pick(SECOND, HEADPHONES_ID);
		await waitForOpenDevices(SPEAKERS_ID, HEADPHONES_ID);
		await waitForView(SECOND, { picked: HEADPHONES });

		await closeOnlyWindowOn(HEADPHONES, SECOND);

		await waitForOpenDevices(SPEAKERS_ID);
		await waitForView(FIRST, { picked: `${OUTPUT_NAME} (default)`, status: '' });
		const entries = await app.inspect.call<unknown[]>('store_dump');
		const outputs = entries.filter(
			(entry) => isRecord(entry) && entry.interface === 'streamline:local-output@1'
		);
		assert.equal(outputs.length, 1);
	});

	/** Adds a window with the defaults of a new one, and shows it. */
	const addOutput = async (): Promise<string> => {
		const added = await rpc('layout_add_instance', {
			moduleId: 'streamline.local-output',
			place: { x: 460, y: 40, width: 420, height: 160 }
		});
		assert.ok(isRecord(added) && typeof added.id === 'string');
		const { id } = added;
		await app.ui.reload();
		await waitUntil('the new window', () => windowView(id), SHELL_TIMEOUT_MS);
		return id;
	};

	it('that wait for a device stay silent when the one that plays closes', async () => {
		const waiting = await addOutput();

		await closeOnlyWindowOn(OUTPUT_NAME, FIRST);

		await waitForOpenDevices();
		await sleep(OPEN_MS);
		assert.deepEqual(await openDevices(), []);
		await waitForView(waiting, {
			picked: 'No output device',
			status: 'Pick a device to play on. The stream keeps going.'
		});
		await rpc('layout_remove_instance', { instanceId: waiting });
	});

	it('play on the default device when there was no window before', async () => {
		const added = await addOutput();

		await waitForOpenDevices(SPEAKERS_ID);
		await waitForView(added, {
			picked: `${OUTPUT_NAME} (default)`,
			status: '',
			volume: '0.0 dB'
		});
	});

	it('move to the next default device when theirs goes, also when another one plays there', async () => {
		const outputs = await app.inspect.call<unknown[]>('store_dump');
		const first = outputs.find(
			(entry) => isRecord(entry) && entry.interface === 'streamline:local-output@1'
		);
		assert.ok(isRecord(first) && typeof first.instance === 'string');
		const onTheDefault = first.instance;
		const onHeadphones = await addOutput();
		await pick(onHeadphones, HEADPHONES_ID);
		await waitForOpenDevices(SPEAKERS_ID, HEADPHONES_ID);

		await soundServer.unplug();

		await waitForOpenDevices(HEADPHONES_ID);
		for (const windowId of [onTheDefault, onHeadphones]) {
			await waitForView(windowId, { picked: `${HEADPHONES} (default)`, status: '' });
			const title = await app.ui.executeScript<string>(
				`return document
					.querySelector('[data-window-id="' + arguments[0] + '"]')
					.getAttribute('aria-label');`,
				windowId
			);
			assert.equal(title, `Local Output: ${HEADPHONES}`);
		}

		// The headphones stay the default device.
		await soundServer.addOutput(OUTPUT_NAME);
		await sleep(LISTED_MS);
		assert.deepEqual(await openDevices(), [HEADPHONES_ID]);
	});
});
