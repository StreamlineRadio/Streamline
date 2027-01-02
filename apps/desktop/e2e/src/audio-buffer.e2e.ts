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
/** Longer than a device takes to open again, and than that needs to reach the window. */
const OPEN_MS = 1_000;
const KEYS = { end: '\uE010', right: '\uE014', escape: '\uE00C' };
const SETTINGS = '[data-testid="menu-settings"]';
const BUFFER_ITEM = '[data-testid="menu-settings-audio-buffer"]';
const buffer = (frames: number) => `[data-testid="menu-settings-audio-buffer-${frames}"]`;
const QUESTION = '[data-modal] [role="dialog"]';
const BUFFERS = [
	'64 frames (1.3 ms)',
	'128 frames (2.7 ms)',
	'256 frames (5.3 ms), default',
	'512 frames (10.7 ms)',
	'1024 frames (21.3 ms)'
];

interface MenuView {
	buffers: { text: string; isPicked: boolean }[];
	notes: string[];
}

const hasSoundServer = await canRunSoundServer();

/** The device is the one of a private sound server, so it plays for nobody. */
describe('the audio buffer in Settings', { skip: !hasSoundServer }, () => {
	let soundServer: SoundServer;
	let app: RunningApp;

	const stateOf = async (interfaceId: string): Promise<Record<string, unknown>> => {
		const entries = await app.inspect.call<unknown[]>('store_dump');
		const entry = entries.find(
			(candidate) => isRecord(candidate) && candidate.interface === interfaceId
		);
		return isRecord(entry) && isRecord(entry.state) ? entry.state : {};
	};

	const stored = async () => (await stateOf('streamline:settings@1'))['audio.bufferFrames'];

	/** What the device takes at once, as PipeWire asks for it. */
	const waitForRealBuffer = (frames: number) =>
		waitUntil(`a buffer of ${frames} frames`, async () => {
			const { devices } = await stateOf('streamline:audio-clock@1');
			assert.ok(Array.isArray(devices) && isRecord(devices[0]));
			assert.equal(devices[0].bufferFrames, frames);
			return true;
		});

	const isThere = (selector: string) =>
		app.ui.executeScript<boolean>(
			`return document.querySelector(arguments[0]) !== null;`,
			selector
		);

	const focusedText = () =>
		app.ui.executeScript<string>(`return document.activeElement.textContent.trim();`);

	const hasFocus = (selector: string) =>
		app.ui.executeScript<boolean>(
			`return document.activeElement === document.querySelector(arguments[0]);`,
			selector
		);

	/**
	 * Of the menu bar, the status bar, and every window and everything in it. On a busy machine the warning
	 * about sound that was late can come up at any time. Its room in the status bar is always there.
	 */
	const places = () =>
		app.ui.executeScript<number[][]>(
			`return [...document.querySelectorAll('body *:not(option)')]
				.filter((element) => !element.closest('[role="menu"], [data-modal]'))
				.filter((element) => !element.parentElement.closest('[data-slot="warning"]'))
				.map((element) => {
					const { x, y, width, height } = element.getBoundingClientRect();
					return [x, y, width, height];
				});`
		);

	const openBuffers = async () => {
		await app.ui.click(SETTINGS);
		await waitUntil('the focus in the Settings menu', async () => !(await hasFocus(SETTINGS)));
		await app.ui.typeInFocused(KEYS.end);
		await waitUntil('Audio buffer to have the focus', () => hasFocus(BUFFER_ITEM));
		await app.ui.typeInFocused(KEYS.right);
		await waitUntil('the buffers', () => isThere(buffer(64)));
	};

	const noMenuIsOpen = async () => !(await isThere('[role="menu"]'));

	const closeMenus = async () => {
		await app.ui.typeInFocused(KEYS.escape);
		await app.ui.typeInFocused(KEYS.escape);
		await waitUntil('the menus to close', noMenuIsOpen);
	};

	const menuView = async () => {
		await openBuffers();
		const view = await app.ui.executeScript<MenuView>(
			`const menu = document.querySelector('[data-level="sub"]');
			const radios = [...menu.querySelectorAll('[role="menuitemradio"]')];
			const texts = radios.map((radio) => radio.textContent.trim());
			return {
				buffers: radios.map((radio, i) => ({
					text: texts[i],
					isPicked: radio.getAttribute('aria-checked') === 'true'
				})),
				notes: menu.innerText.split('\\n').map((line) => line.trim())
					.filter((line) => line !== '' && !texts.includes(line))
			};`
		);
		await closeMenus();
		return view;
	};

	const pick = async (frames: number) => {
		await openBuffers();
		await app.ui.click(buffer(frames));
		await waitUntil('the menus to close', noMenuIsOpen);
	};

	const answer = (text: string) =>
		app.ui.executeScript(
			`const buttons = [...document.querySelectorAll(arguments[0] + ' button')];
			buttons.find((button) => button.textContent.trim() === arguments[1]).click();
			return null;`,
			QUESTION,
			text
		);

	before(
		async () => {
			soundServer = await SoundServer.start();
			app = await startApp({ environment: soundServer.appEnvironment });
			await waitUntil('the menu bar', () => isThere(SETTINGS), SHELL_TIMEOUT_MS);
			await ignoreFocusLossOfTheSystem(app);
			await waitUntil('the output of the sound server', async () => {
				const { engine } = await readStats(app.inspect);
				assert.deepEqual(engine.outputDevices, [`pipewire:${OUTPUT_NAME}`]);
				return true;
			});
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		await soundServer?.stop();
	});

	it('is 256 frames until the user picks another, and then the device runs at that', async () => {
		await waitForRealBuffer(256);
		const { buffers, notes } = await menuView();
		assert.deepEqual(
			buffers,
			BUFFERS.map((text) => ({ text, isPicked: text.endsWith('default') }))
		);
		assert.equal(notes.length, 1, `only the explanation: ${notes.join(' / ')}`);
		const before = await places();

		for (const frames of [64, 1024]) {
			await pick(frames);

			await waitForRealBuffer(frames);
			assert.equal(await isThere(QUESTION), false, 'nothing is on air');
			await sleep(OPEN_MS);
			assert.deepEqual(await places(), before);
			const picked = (await menuView()).buffers.filter(({ isPicked }) => isPicked);
			assert.deepEqual(
				picked.map(({ text }) => text),
				[BUFFERS[frames === 64 ? 0 : 4]]
			);
		}
		const { engine } = await readStats(app.inspect);
		assert.equal(engine.clock, 'device');
	});

	it('asks first on air, with Cancel as the default answer', async () => {
		await app.inspect.call('set_on_air', { encoderId: 'main', onAir: true });
		try {
			const before = await places();
			await pick(128);
			await waitUntil('the question', () => isThere(QUESTION));
			assert.match(await app.ui.text(QUESTION), /The sound on this computer stops for a moment/);
			await waitUntil('Cancel to have the focus', async () => (await focusedText()) === 'Cancel');
			await answer('Cancel');
			await waitUntil('the question to close', async () => !(await isThere(QUESTION)));
			await sleep(OPEN_MS);
			assert.equal(await stored(), 1024);
			await waitForRealBuffer(1024);

			await pick(128);
			await waitUntil('the question', () => isThere(QUESTION));
			await answer('Change');
			await waitForRealBuffer(128);
			assert.equal(await stored(), 128);
			assert.equal(await isThere(QUESTION), false);
			assert.deepEqual(await places(), before);
		} finally {
			await app.inspect.call('set_on_air', { encoderId: 'main', onAir: false });
		}
	});
});
