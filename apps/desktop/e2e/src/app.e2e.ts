import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { appEnvironment, appPath, startApp, twoFreePorts, type RunningApp } from './app.ts';
import { waitUntil } from './wait.ts';

interface StoreEntry {
	instance: string;
	interface: string;
	state: Record<string, unknown>;
}

describe('the real app', () => {
	let app: RunningApp;

	before(
		async () => {
			app = await startApp();
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
	});

	it('serves the UI from the binary and not from a dev server', async () => {
		const origin = await app.ui.executeScript<string>('return window.location.origin');

		assert.ok(['tauri://localhost', 'http://tauri.localhost'].includes(origin), origin);
	});

	it('shows the shell in the main window', async () => {
		await waitUntil('the menu bar', async () =>
			(await app.ui.text('[role="menubar"]')).includes('Help')
		);
	});

	it('sizes an icon under the release CSP, which refuses injected styles', async () => {
		const icon = await app.ui.executeScript<{ height: string; fontSize: string }>(`
			document.body.insertAdjacentHTML('beforeend', '<svg id="e2e-icon" class="svg-inline--fa" viewBox="0 0 512 512"></svg>');
			const iconElement = document.getElementById('e2e-icon');
			const { height, fontSize } = getComputedStyle(iconElement);
			iconElement.remove();
			return { height, fontSize };
		`);

		assert.equal(
			icon.height,
			icon.fontSize,
			'the .svg-inline--fa rule gives an icon a height of 1em'
		);
	});

	it('shows the version that the app answers to an rpc call', async () => {
		const version = await app.inspect.call<string>('rpc', { command: 'app_version' });

		await waitUntil('the version in the status bar', async () =>
			(await app.ui.text('body')).includes(`v${version}`)
		);
	});

	it('dumps the store that the app publishes', async () => {
		const entries = await app.inspect.call<StoreEntry[]>('store_dump');

		assert.ok(entries.some((entry) => entry.interface === 'streamline:settings@1'));
	});

	it('clicks and types in what a script puts in the page', async () => {
		await app.inspect.call('eval', {
			script: `
				document.body.insertAdjacentHTML('beforeend', '<button id="e2e-probe">Probe</button><input id="e2e-input">');
				document.getElementById('e2e-probe').addEventListener('click', () => {
					document.title = document.getElementById('e2e-input').value;
				});
			`
		});

		await waitUntil('the probe', async () => (await app.ui.text('#e2e-probe')) === 'Probe');
		await app.ui.type('#e2e-input', 'typed by the driver');
		await app.ui.click('#e2e-probe');

		assert.equal(await app.ui.title(), 'typed by the driver');
	});
});

// Only WebKit says in the output of tauri-driver that a port was taken.
describe('a taken port', { skip: process.platform !== 'linux' }, () => {
	it(
		'of the native driver does not keep the app from starting',
		{ timeout: 120_000 },
		async (testContext) => {
			// The native driver of another suite: it has a status too, so tauri-driver looks ready.
			const requests: string[] = [];
			const otherDriver = createServer((request, response) => {
				requests.push(`${request.method} ${request.url}`);
				if (request.url === '/status') response.end('{"value":{"ready":true}}');
				else request.socket.destroy();
			});
			await new Promise<void>((resolve) => otherDriver.listen(0, '127.0.0.1', resolve));
			testContext.after(() => otherDriver.close());
			const takenPort = (otherDriver.address() as AddressInfo).port;
			let picks = 0;

			const app = await startApp({
				pickPorts: async () => {
					const [port, freePort] = await twoFreePorts();
					return [port, picks++ === 0 ? takenPort : freePort];
				}
			});
			testContext.after(() => app.stop());

			assert.equal(picks, 2);
			assert.ok(!requests.includes('POST /session'), requests.join(', '));
		}
	);

	it(
		"of the app's inspector does not keep the app from starting",
		{ timeout: 120_000 },
		async (testContext) => {
			const folder = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			testContext.after(() => rm(folder, { recursive: true, force: true }));
			// The first time, something else listens on the inspector's port before the app does.
			const application = path.join(folder, 'app.sh');
			await writeFile(
				application,
				`#!/bin/sh
if mkdir '${folder}/taken' 2>/dev/null; then
	'${process.execPath}' -e "require('node:net').createServer().listen(\${WEBKIT_INSPECTOR_SERVER##*:}, '127.0.0.1', () => require('node:fs').writeFileSync('${folder}/listening', ''))" &
	while [ ! -e '${folder}/listening' ]; do sleep 0.05; done
fi
exec '${appPath}' "$@"
`,
				{ mode: 0o755 }
			);
			let picks = 0;

			const app = await startApp({
				application,
				pickPorts: () => {
					picks++;
					return twoFreePorts();
				}
			});
			testContext.after(() => app.stop());

			assert.equal(picks, 2);
		}
	);
});

describe('the environment of the app', () => {
	it('adds the given variables to the ones of this process', (testContext) => {
		process.env.STREAMLINE_E2E_INHERITED = 'yes';
		testContext.after(() => {
			delete process.env.STREAMLINE_E2E_INHERITED;
		});

		const environment = appEnvironment('/run/data', { STREAMLINE_AUDIO_BACKEND: 'null' });

		assert.equal(environment.STREAMLINE_AUDIO_BACKEND, 'null');
		assert.equal(environment.STREAMLINE_E2E_INHERITED, 'yes');
	});

	it('starts the app in the background unless the process or the variables say otherwise', (testContext) => {
		const inherited = process.env.STREAMLINE_START_IN_BACKGROUND;
		testContext.after(() => {
			if (inherited === undefined) delete process.env.STREAMLINE_START_IN_BACKGROUND;
			else process.env.STREAMLINE_START_IN_BACKGROUND = inherited;
		});
		delete process.env.STREAMLINE_START_IN_BACKGROUND;

		assert.equal(appEnvironment('/run/data').STREAMLINE_START_IN_BACKGROUND, '1');
		assert.equal(
			appEnvironment('/run/data', { STREAMLINE_START_IN_BACKGROUND: '0' })
				.STREAMLINE_START_IN_BACKGROUND,
			'0'
		);
		process.env.STREAMLINE_START_IN_BACKGROUND = '0';
		assert.equal(appEnvironment('/run/data').STREAMLINE_START_IN_BACKGROUND, '0');
	});

	it('keeps the data folder of the run, whatever the variables say', () => {
		const environment = appEnvironment('/run/data', { STREAMLINE_DATA_DIR: '/somewhere/else' });

		assert.equal(environment.STREAMLINE_DATA_DIR, '/run/data');
	});
});
