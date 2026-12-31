import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { readStats } from './health.ts';
import { decodePng } from './ink.ts';
import { canRunSoundServer, SoundServer } from './sound-server.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
/** The app looks for a lost output after 1, 2, 4 and 8 s, and opens it at the first look that finds it. */
const RETURN_TIMEOUT_MS = 20_000;
const KNOWN = 'streamline-e2e-headphones';
const KNOWN_ID = `pipewire:${KNOWN}`;
const NEW = 'streamline-e2e-monitor';
const NEW_ID = `pipewire:${NEW}`;
const LONG_NAME =
	'A very long name of a monitor with speakers, digital stereo over a very long cable';
/** The right end of the list, with the arrow, in CSS px. */
const ARROW_WIDTH = 26;
const KEYS = { end: '\uE010', up: '\uE013', right: '\uE014', escape: '\uE00C' };
const SETTINGS = '[data-testid="menu-settings"]';
const CLOCK_ITEM = '[data-testid="menu-settings-audio-clock"]';

const outputWindow = (id: string, deviceId: string, x: number, y: number, width: number) => ({
	id,
	moduleId: 'streamline.local-output',
	title: '',
	x,
	y,
	width,
	height: 150,
	zIndex: 1,
	minimized: false,
	settingsJson: JSON.stringify({ deviceId })
});
const WINDOWS = {
	known: outputWindow('output-known', KNOWN_ID, 20, 20, 420),
	new: outputWindow('output-new', NEW_ID, 20, 190, 420),
	small: outputWindow('output-small', NEW_ID, 20, 360, 200)
};

const hasSoundServer = await canRunSoundServer();

/** The devices are the ones of a private sound server, so they play for nobody. */
describe('a picked device that is not there when the app starts', { skip: !hasSoundServer }, () => {
	let soundServer: SoundServer;
	let dataDir: string;
	let app: RunningApp;

	const rpc = (command: string, args: object) => app.inspect.call('rpc', { command, args });

	const waitForOpenDevice = (...deviceIds: string[]) =>
		waitUntil(
			'the devices that are open',
			async () => {
				assert.deepEqual((await readStats(app.inspect)).engine.outputDevices, deviceIds);
				return true;
			},
			RETURN_TIMEOUT_MS
		);

	const start = async () => {
		const environment = { ...soundServer.appEnvironment, LANGUAGE: 'en' };
		app = await startApp({ dataDir, environment });
		await ignoreFocusLossOfTheSystem(app);
	};

	const waitForDevice = (windowId: string, device: string) =>
		waitUntil(
			`${windowId} to show ${device}`,
			async () => {
				const shown = await app.ui.executeScript<string>(
					`const list = document.querySelector('[data-window-id="' + arguments[0] + '"] select');
					return list.selectedOptions[0].textContent.trim();`,
					windowId
				);
				assert.equal(shown, device);
				return true;
			},
			SHELL_TIMEOUT_MS
		);

	/** Of every window and everything in it, but the text of its title: that has the name of the device. */
	const places = () =>
		app.ui.executeScript<number[][]>(
			`const inWindows = '[data-window-id] *:not(option, [data-drag-handle] > span)';
			return [...document.querySelectorAll('[data-window-id], ' + inWindows)].map((element) => {
				const { x, y, width, height } = element.getBoundingClientRect();
				return [x, y, width, height];
			});`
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

	const waitForClocks = (...clocks: string[]) =>
		waitUntil('the clocks to pick from', async () => {
			assert.deepEqual(await offeredClocks(), ['Auto', 'Timer', ...clocks]);
			return true;
		});

	/** What is painted of a list, on the left and where the arrow is. */
	const paintedList = async (windowId: string) => {
		const list = `[data-window-id="${windowId}"] select`;
		const width = await app.ui.executeScript<number>(
			`return document.querySelector(arguments[0]).getBoundingClientRect().width;`,
			list
		);
		const picture = decodePng(await app.ui.screenshot(list));
		const arrowStart = Math.round(picture.width * (1 - ARROW_WIDTH / width));
		const columns = (from: number, to: number) =>
			Array.from({ length: picture.height }, (_, row) => {
				const start = row * picture.width;
				return picture.pixels
					.subarray((start + from) * picture.channels, (start + to) * picture.channels)
					.toString('hex');
			}).join();
		return { name: columns(0, arrowStart), arrow: columns(arrowStart, picture.width) };
	};

	before(
		async () => {
			soundServer = await SoundServer.start();
			await soundServer.addOutput(KNOWN, 'Headphones');
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			await start();
			await rpc('layout_save', {
				layout: {
					id: 'main',
					name: 'Main',
					isActive: true,
					createdAt: 0,
					updatedAt: 0,
					instances: Object.values(WINDOWS)
				}
			});
			await rpc('settings_set', { key: 'audio.clock', value: KNOWN_ID });
			await waitForOpenDevice(KNOWN_ID);
			await app.stop({ keepData: true });
			await soundServer.remove(KNOWN);
			await start();
			await app.ui.resizeWindow(1200, 640);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		await soundServer?.stop();
		if (dataDir) await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	it('has the name that it had when it was last there, in its window and as the clock', async () => {
		await waitForDevice(WINDOWS.known.id, 'Headphones (missing)');
		await waitForClocks('Headphones (missing)');
	});

	it('has its id until it was there once, and nothing moves when the name comes', async () => {
		const newWindows = [WINDOWS.new.id, WINDOWS.small.id];
		await rpc('settings_set', { key: 'audio.clock', value: NEW_ID });
		for (const id of newWindows) await waitForDevice(id, `${NEW_ID} (missing)`);
		await waitForClocks(`${NEW_ID} (missing)`);
		const before = await places();

		await soundServer.addOutput(NEW, LONG_NAME);
		await waitForOpenDevice(NEW_ID);
		await soundServer.remove(NEW);

		for (const id of newWindows) await waitForDevice(id, `${LONG_NAME} (missing)`);
		assert.deepEqual(await places(), before);
		await waitForClocks(`${LONG_NAME} (missing)`);
	});

	it('has a long name that ends before the arrow of the list', async () => {
		for (const id of [WINDOWS.new.id, WINDOWS.small.id]) {
			const withName = await paintedList(id);
			await app.ui.executeScript(
				`document.querySelector('[data-window-id="' + arguments[0] + '"] select').style.color =
					'transparent';
				return null;`,
				id
			);
			const withoutName = await paintedList(id);

			assert.ok(withName.name !== withoutName.name, `${id} shows no name`);
			assert.ok(withName.arrow === withoutName.arrow, `${id} has the name under the arrow`);
		}
	});
});
