import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { canRunSoundServer, OUTPUT_NAME, SoundServer } from './sound-server.ts';
import { clickSystemMouse, pressSystemKeys, systemWindows } from './system-keys.ts';
import { waitUntil } from './wait.ts';
import { appProcessIds } from './webprocess.ts';

const SHELL_TIMEOUT_MS = 30_000;
const HEADPHONES = 'streamline-e2e-headphones';
const MONITOR = 'streamline-e2e-monitor';
const MICROPHONE = 'streamline-e2e-microphone';

const output = (name: string, isDefault: boolean) => ({ id: `pipewire:${name}`, name, isDefault });

/** What the window shows of its list, and where its controls are. */
interface WindowView {
	options: string[];
	selected: string;
	status: string;
	places: { x: number; y: number; width: number; height: number }[];
}

const hasSoundServer = await canRunSoundServer();

describe('audio devices that come and go', { skip: !hasSoundServer }, () => {
	let soundServer: SoundServer;
	let app: RunningApp;

	const devices = async (): Promise<unknown> => {
		const entries = await app.inspect.call<unknown[]>('store_dump');
		const entry = entries.find(
			(candidate) => isRecord(candidate) && candidate.interface === 'streamline:audio-devices@1'
		);
		return isRecord(entry) ? entry.state : undefined;
	};

	const waitForDevices = (expected: unknown) =>
		waitUntil(`the store to list ${JSON.stringify(expected)}`, async () => {
			assert.deepEqual(await devices(), expected);
			return true;
		});

	const windowView = () =>
		app.ui.executeScript<WindowView>(
			`const root = document.querySelector('[data-local-output]');
			const list = root.querySelector('select');
			return {
				options: [...list.options].map((option) => option.textContent.trim()),
				selected: list.selectedOptions[0].textContent.trim(),
				status: root.querySelector('[role=status]').textContent.trim(),
				places: [root, ...root.querySelectorAll('*:not(option)')].map((element) => {
					const { x, y, width, height } = element.getBoundingClientRect();
					return { x, y, width, height };
				})
			};`
		);

	/** The list shows these, and nothing in the window moved since \`earlier\`. */
	const assertOnlyOptionsChanged = async (options: string[], earlier: WindowView) => {
		const view = await waitUntil(`the list to show ${options.join(', ')}`, async () => {
			const seen = await windowView();
			assert.deepEqual(seen.options, options);
			return seen;
		});
		assert.deepEqual(view, { ...earlier, options });
	};

	before(
		async () => {
			soundServer = await SoundServer.start();
			app = await startApp({ environment: soundServer.appEnvironment });
			await app.inspect.call('rpc', {
				command: 'layout_save',
				args: {
					layout: {
						id: 'main',
						name: 'Main',
						isActive: true,
						createdAt: 0,
						updatedAt: 0,
						instances: [
							{
								id: 'local-output-a',
								moduleId: 'streamline.local-output',
								title: 'Local Output',
								x: 40,
								y: 40,
								width: 420,
								height: 160,
								zIndex: 1,
								minimized: false,
								settingsJson: '{}'
							}
						]
					}
				}
			});
			await app.ui.reload();
			await waitUntil(
				'the local output window',
				async () => (await windowView()).selected.includes(OUTPUT_NAME),
				SHELL_TIMEOUT_MS
			);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		await soundServer?.stop();
	});

	it('are in the store and in the list of the window while they are plugged in, and nothing moves', async () => {
		await waitForDevices({ outputs: [output(OUTPUT_NAME, true)], inputs: [] });
		const before = await windowView();
		assert.deepEqual(before.options, [`${OUTPUT_NAME} (default)`]);

		await soundServer.addOutput(HEADPHONES);
		await soundServer.addMicrophone(MICROPHONE);

		await waitForDevices({
			outputs: [output(OUTPUT_NAME, true), output(HEADPHONES, false)],
			inputs: [{ id: `pipewire:${MICROPHONE}`, name: MICROPHONE, isDefault: false, channels: 1 }]
		});
		await assertOnlyOptionsChanged([`${OUTPUT_NAME} (default)`, HEADPHONES], before);

		await soundServer.remove(HEADPHONES);
		await soundServer.remove(MICROPHONE);

		await waitForDevices({ outputs: [output(OUTPUT_NAME, true)], inputs: [] });
		await assertOnlyOptionsChanged([`${OUTPUT_NAME} (default)`], before);
	});

	it('never pick another device than the one that was clicked when one goes while the list is open', async () => {
		await soundServer.addOutput(HEADPHONES);
		await soundServer.addOutput(MONITOR);
		const outputs = [`${OUTPUT_NAME} (default)`, HEADPHONES, MONITOR];
		await waitUntil('the list to show the outputs', async () => {
			assert.deepEqual((await windowView()).options, outputs);
			return true;
		});

		// WebDriver has a pointer of its own, which doesn't reach the popup.
		const [processId] = await appProcessIds(app.dataDir);
		assert.ok(processId);
		const [mainWindow] = await systemWindows(processId);
		assert.ok(mainWindow);
		const list = await app.ui.executeScript<{ x: number; y: number }>(
			`const { x, y, width, height } = document
				.querySelector('[data-local-output] select')
				.getBoundingClientRect();
			return { x: x + width / 2, y: y + height / 2 };`
		);
		await clickSystemMouse(mainWindow, list);
		await waitUntil('the popup', async () => (await systemWindows(processId)).length > 1);

		await soundServer.remove(HEADPHONES);
		await waitForDevices({
			outputs: [output(OUTPUT_NAME, true), output(MONITOR, false)],
			inputs: []
		});
		// The popup still shows the headphones, one below the output that plays.
		await pressSystemKeys('Down', 'Return');

		const view = await waitUntil('the pick to fail', async () => {
			const seen = await windowView();
			return seen.status !== '' && seen;
		});
		assert.equal(view.status, "That device isn't there any more.");
		assert.equal(view.selected, `${OUTPUT_NAME} (default)`);
		assert.deepEqual(view.options, [`${OUTPUT_NAME} (default)`, MONITOR]);
	});
});
