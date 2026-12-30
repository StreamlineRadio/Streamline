import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { readStats } from './health.ts';
import { canRunSoundServer, OUTPUT_NAME, SoundServer } from './sound-server.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
/** The app looks for a lost output after 1, 2, 4 and 8 s, and opens it at the first look that finds it. */
const RETURN_TIMEOUT_MS = 20_000;
/** What the app asks of a device, in frames. */
const DEFAULT_BUFFER = 256;
/** Longer than a change in the store needs to reach the window. */
const PATCH_MS = 300;
const KEYS = { end: '\uE010', up: '\uE013', right: '\uE014', escape: '\uE00C' };
const SETTINGS = '[data-testid="menu-settings"]';
const CLOCK_ITEM = '[data-testid="menu-settings-audio-clock"]';
const TIMER = '[data-testid="menu-settings-audio-clock-timer"]';
const OUTPUT_ID = `pipewire:${OUTPUT_NAME}`;
const OUTPUT = `[data-testid="menu-settings-audio-clock-${OUTPUT_ID}"]`;

interface ClockView {
	clocks: { text: string; isPicked: boolean }[];
	/** Of everything in the menu bar and its menus. */
	places: number[][];
}

const hasSoundServer = await canRunSoundServer();

/** The device is the one of a private sound server, so it plays for nobody. */
describe('the audio clock in Settings', { skip: !hasSoundServer }, () => {
	let soundServer: SoundServer;
	let app: RunningApp;

	const engineClock = async () => (await readStats(app.inspect)).engine.clock;

	const stateOf = async (interfaceId: string): Promise<Record<string, unknown>> => {
		const entries = await app.inspect.call<unknown[]>('store_dump');
		const entry = entries.find(
			(candidate) => isRecord(candidate) && candidate.interface === interfaceId
		);
		return isRecord(entry) && isRecord(entry.state) ? entry.state : {};
	};

	const outputStatus = async () => (await stateOf('streamline:local-output@1')).status;

	/** The app looks at its devices every 100 ms, and the menu keeps the list it opened with. */
	const waitForOffer = (isThere: boolean) =>
		waitUntil(`the output to be ${isThere ? 'there' : 'missing'}`, async () => {
			const { devices } = await stateOf('streamline:audio-clock@1');
			const bufferFrames = isThere ? DEFAULT_BUFFER : null;
			assert.deepEqual(devices, [
				{
					id: OUTPUT_ID,
					name: OUTPUT_NAME,
					isInput: false,
					isThere,
					isPluggedIn: isThere,
					bufferFrames
				}
			]);
			return true;
		});

	const waitForClock = (clock: 'device' | 'timer') =>
		waitUntil(
			`the ${clock} as the clock`,
			async () => (await engineClock()) === clock,
			RETURN_TIMEOUT_MS
		);

	const hasFocus = (selector: string) =>
		app.ui.executeScript<boolean>(
			`return document.activeElement === document.querySelector(arguments[0]);`,
			selector
		);

	const openClocks = async () => {
		await app.ui.click(SETTINGS);
		await waitUntil('the focus in the Settings menu', async () => !(await hasFocus(SETTINGS)));
		await app.ui.typeInFocused(KEYS.end);
		await app.ui.typeInFocused(KEYS.up);
		await waitUntil('Audio clock to have the focus', () => hasFocus(CLOCK_ITEM));
		await app.ui.typeInFocused(KEYS.right);
		await waitUntil('the clocks', () =>
			app.ui.executeScript<boolean>(`return document.querySelector(arguments[0]) !== null;`, TIMER)
		);
	};

	const clockView = () =>
		app.ui.executeScript<ClockView>(
			`const bar = document.querySelector('[role="menubar"]');
			const radios = [...bar.querySelectorAll('[data-level="sub"] [role="menuitemradio"]')];
			return {
				clocks: radios.map((radio) => ({
					text: radio.textContent.trim(),
					isPicked: radio.getAttribute('aria-checked') === 'true'
				})),
				places: [bar, ...bar.querySelectorAll('*')].map((element) => {
					const { x, y, width, height } = element.getBoundingClientRect();
					return [x, y, width, height];
				})
			};`
		);

	const closeMenus = async () => {
		await app.ui.typeInFocused(KEYS.escape);
		await app.ui.typeInFocused(KEYS.escape);
		await waitUntil('the menus to close', noMenuIsOpen);
	};

	const noMenuIsOpen = () =>
		app.ui.executeScript<boolean>(`return document.querySelector('[role="menu"]') === null;`);

	const pick = async (selector: string, setting: string) => {
		await openClocks();
		await app.ui.click(selector);
		await app.inspect.call('wait_for', {
			instance: 'host',
			interface: 'streamline:settings@1',
			field: 'audio.clock',
			equals: setting,
			timeoutMs: 10_000
		});
		await waitUntil('the menus to close', noMenuIsOpen);
	};

	const clocksWith = (picked: string, output = OUTPUT_NAME) =>
		['Auto', 'Timer', output].map((text) => ({ text, isPicked: text === picked }));

	before(
		async () => {
			soundServer = await SoundServer.start();
			app = await startApp({ environment: soundServer.appEnvironment });
			await waitUntil(
				'the menu bar',
				() =>
					app.ui.executeScript<boolean>(
						`return document.querySelector(arguments[0]) !== null;`,
						SETTINGS
					),
				SHELL_TIMEOUT_MS
			);
			await ignoreFocusLossOfTheSystem(app);
			await waitUntil('the output of the sound server', async () => {
				assert.deepEqual((await readStats(app.inspect)).engine.outputDevices, [OUTPUT_ID]);
				return true;
			});
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		await soundServer?.stop();
	});

	it('is the device of Local Output until the user picks the timer, and that device plays on', async () => {
		await waitForClock('device');
		await openClocks();
		assert.deepEqual((await clockView()).clocks, clocksWith('Auto'));
		await closeMenus();

		await pick(TIMER, 'timer');

		await waitForClock('timer');
		assert.equal(await outputStatus(), 'open');
		await openClocks();
		assert.deepEqual((await clockView()).clocks, clocksWith('Timer'));
		await closeMenus();
	});

	it('is the timer while the picked device is gone, and nothing in an open menu moves', async () => {
		await pick(OUTPUT, OUTPUT_ID);
		await waitForClock('device');
		await openClocks();
		const before = await clockView();
		assert.deepEqual(before.clocks, clocksWith(OUTPUT_NAME));

		await soundServer.unplug();
		await waitForClock('timer');
		await waitForOffer(false);
		await sleep(PATCH_MS);
		assert.deepEqual(await clockView(), before);
		await closeMenus();

		const missing = `${OUTPUT_NAME} (missing)`;
		await openClocks();
		assert.deepEqual((await clockView()).clocks, clocksWith(missing, missing));
		await closeMenus();

		await soundServer.plugIn();
		await waitForClock('device');
		await waitForOffer(true);
		await openClocks();
		assert.deepEqual((await clockView()).clocks, clocksWith(OUTPUT_NAME));
		await closeMenus();
	});
});
