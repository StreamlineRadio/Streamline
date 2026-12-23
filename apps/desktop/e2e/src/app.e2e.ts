import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { appEnvironment, startApp, type RunningApp } from './app.ts';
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
