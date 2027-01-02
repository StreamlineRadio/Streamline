import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const OUTPUT_INTERFACE = 'streamline:local-output@1';
const DEVICES_INTERFACE = 'streamline:audio-devices@1';

/** On the null backend there is no device to play on, so these steps cover what the window does then. */
describe('the local output on the null backend', () => {
	let app: RunningApp;

	const windowId = 'local-output-a';

	const state = async (interfaceId: string): Promise<Record<string, unknown>> => {
		const entries = await app.inspect.call<unknown>('store_dump');
		const entry = Array.isArray(entries)
			? entries.find((candidate) => isRecord(candidate) && candidate.interface === interfaceId)
			: undefined;
		return isRecord(entry) && isRecord(entry.state) ? entry.state : {};
	};

	const outputState = () => state(OUTPUT_INTERFACE);

	const text = (testId: string) =>
		app.ui.executeScript<string>(
			`return document.querySelector('[data-testid="${testId}"]')?.textContent?.trim() ?? ''`
		);

	const inWindow = `document.querySelector('[data-testid="local-output-status"]').parentElement`;

	const deviceList = () =>
		app.ui.executeScript<{ disabled: boolean; options: string[] }>(
			`const list = ${inWindow}.querySelector('select');
			return { disabled: list.disabled, options: [...list.options].map((option) => option.textContent.trim()) };`
		);

	const engineBlocks = async () => {
		const stats = await app.inspect.call('stats');
		return isRecord(stats) && isRecord(stats.engine) ? Number(stats.engine.blocks) : 0;
	};

	before(
		async () => {
			app = await startApp({ environment: { STREAMLINE_AUDIO_BACKEND: 'null' } });
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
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
								id: windowId,
								moduleId: 'streamline.local-output',
								title: 'Local Output',
								x: 40,
								y: 40,
								width: 300,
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
				async () => (await text('local-output-volume')) !== '',
				SHELL_TIMEOUT_MS
			);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
	});

	it('shows that there is no output device, and that the stream keeps going', async () => {
		assert.deepEqual(await outputState(), {
			deviceId: null,
			deviceName: null,
			status: 'none',
			volume: 1,
			delayMs: 0
		});
		assert.deepEqual(await deviceList(), { disabled: true, options: ['No output device'] });
		await waitUntil(
			'the status line',
			async () =>
				(await text('local-output-status')) === 'No output device. The stream keeps going.'
		);
		const blocks = await engineBlocks();
		await waitUntil('the engine to go on', async () => (await engineBlocks()) > blocks + 10);
	});

	it('has no devices to list, and refuses a pick', async () => {
		assert.deepEqual(await state(DEVICES_INTERFACE), { outputs: [], inputs: [] });
		await assert.rejects(
			app.inspect.call('rpc', {
				command: 'output_select',
				args: { windowId, deviceId: 'pipewire:headphones' }
			}),
			/the null backend has no output devices/
		);
		assert.equal((await outputState()).status, 'none');
	});

	it('gives the label of a device list that works no cursor of a control that is off', async () => {
		// With devices to pick and none in use, the list works and still has an option that is off.
		// The null backend has no device, so the list is made to work here.
		const cursor = await app.ui.executeScript<string>(
			`const list = ${inWindow}.querySelector('select');
			list.disabled = false;
			const { cursor } = getComputedStyle(list.closest('label'));
			list.disabled = true;
			return cursor;`
		);

		assert.notEqual(cursor, 'no-drop');
	});

	it('sets the volume from the slider and shows it in dB', async () => {
		await app.ui.executeScript(
			`const slider = ${inWindow}.querySelector('input[aria-label="Volume"]');
			slider.value = '0.5';
			slider.dispatchEvent(new Event('input', { bubbles: true }));
			return null;`
		);

		await waitUntil('the volume in the store', async () => (await outputState()).volume === 0.5);
		await waitUntil(
			'the volume label',
			async () => (await text('local-output-volume')) === '-6.0 dB'
		);
	});
});
