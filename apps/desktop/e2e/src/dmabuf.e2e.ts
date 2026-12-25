import assert from 'node:assert/strict';
import { rm } from 'node:fs/promises';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { waitUntil } from './wait.ts';
import { webProcessEnvironments } from './webprocess.ts';

const VARIABLE = 'WEBKIT_DISABLE_DMABUF_RENDERER';
const SHELL_TIMEOUT_MS = 30_000;
const STORE_TIMEOUT_MS = 10_000;
const BAR = '[role="menubar"]';
const SETTINGS_TITLE = '[data-testid="menu-settings"]';
const GRAPHICS_ITEM = '[data-testid="menu-settings-graphics"]';
const DMABUF_ITEM = '[data-testid="menu-settings-graphics-dmabuf-renderer"]';
const NULL_AUDIO = { STREAMLINE_AUDIO_BACKEND: 'null' };

/** The `WEBKIT_DISABLE_DMABUF_RENDERER` entry of every web process of the app: none, or its value. */
const variableOfWebProcesses = async (app: RunningApp): Promise<Array<string | undefined>> => {
	const environments = await waitUntil('a web process', async () => {
		const found = await webProcessEnvironments(app.dataDir);
		return found.length > 0 && found;
	});
	return environments.map((entries) =>
		entries.find((entry) => entry.startsWith(`${VARIABLE}=`))?.slice(VARIABLE.length + 1)
	);
};

const waitForMenuBar = async (app: RunningApp) => {
	await waitUntil(
		'the menu bar',
		async () => (await app.ui.text(BAR)).includes('Help'),
		SHELL_TIMEOUT_MS
	);
	await ignoreFocusLossOfTheSystem(app);
};

describe('the DMABUF renderer of the web view', { skip: process.platform !== 'linux' }, () => {
	const dataDirs: string[] = [];

	before(() => {
		// The run's own environment would otherwise count as the user's.
		delete process.env[VARIABLE];
	});

	after(async () => {
		await Promise.all(dataDirs.map((dir) => rm(dir, { recursive: true, force: true })));
	});

	it('is off by default: the web process starts with the variable set to 1', async () => {
		const app = await startApp({ environment: NULL_AUDIO });
		try {
			assert.deepEqual(await variableOfWebProcesses(app), ['1']);
		} finally {
			await app.stop();
		}
	});

	it('is on after the user turns it on in the Settings menu and starts again', async () => {
		const first = await startApp({ environment: NULL_AUDIO });
		const { dataDir } = first;
		dataDirs.push(dataDir);
		try {
			await waitForMenuBar(first);
			assert.deepEqual(await variableOfWebProcesses(first), ['1']);
			await first.ui.click(SETTINGS_TITLE);
			await first.ui.click(GRAPHICS_ITEM);
			await first.ui.click(DMABUF_ITEM);
			await first.inspect.call('wait_for', {
				instance: 'host',
				interface: 'streamline:settings@1',
				field: 'ui.dmabufRenderer',
				equals: true,
				timeoutMs: STORE_TIMEOUT_MS
			});
			assert.deepEqual(
				await variableOfWebProcesses(first),
				['1'],
				'the running app keeps its renderer until it starts again'
			);
		} finally {
			await first.stop({ keepData: true });
		}

		const second = await startApp({ environment: NULL_AUDIO, dataDir });
		try {
			assert.deepEqual(await variableOfWebProcesses(second), [undefined]);
			await waitForMenuBar(second);
			await second.ui.click(SETTINGS_TITLE);
			await second.ui.click(GRAPHICS_ITEM);
			assert.equal(
				await second.ui.executeScript<string>(
					`return document.querySelector(arguments[0]).getAttribute('aria-checked');`,
					DMABUF_ITEM
				),
				'true'
			);
		} finally {
			await second.stop({ keepData: true });
		}
	});

	for (const value of ['0', '1', '']) {
		it(`leaves a variable of the user alone, set to "${value}", with the setting off`, async () => {
			const app = await startApp({ environment: { ...NULL_AUDIO, [VARIABLE]: value } });
			try {
				assert.deepEqual(await variableOfWebProcesses(app), [value]);
			} finally {
				await app.stop();
			}
		});
	}

	it('leaves a variable of the user alone, set to "0", with the setting on', async () => {
		const app = await startApp({ environment: NULL_AUDIO });
		const { dataDir } = app;
		dataDirs.push(dataDir);
		try {
			await app.inspect.call('rpc', {
				command: 'settings_set',
				args: { key: 'ui.dmabufRenderer', value: true }
			});
		} finally {
			await app.stop({ keepData: true });
		}

		const again = await startApp({
			environment: { ...NULL_AUDIO, [VARIABLE]: '0' },
			dataDir
		});
		try {
			assert.deepEqual(await variableOfWebProcesses(again), ['0']);
		} finally {
			await again.stop();
		}
	});
});
