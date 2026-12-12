import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { waitUntil } from './wait.ts';

const FIXTURES_DIR = path.resolve(import.meta.dirname, '../../../../fixtures/audio');
const FIXTURE = 'wav.wav';
const STORE_TIMEOUT_MS = 10_000;

const isRecord = (value: unknown): value is Record<string, unknown> =>
	typeof value === 'object' && value !== null;

const isFixtureCopies = (value: unknown): value is { files: string[] } =>
	isRecord(value) &&
	Array.isArray(value.files) &&
	value.files.every((file) => typeof file === 'string');

describe('the app on the null backend', () => {
	let app: RunningApp;

	before(
		async () => {
			app = await startApp({ env: { STREAMLINE_AUDIO_BACKEND: 'null' } });
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
	});

	it('shows the shell in the main window', async () => {
		await waitUntil('the heading', async () => (await app.ui.text('h1')) === 'Streamline');
	});

	it('is healthy as it starts', async () => {
		await app.inspect.call('wait_for', {
			instance: 'host',
			interface: 'streamline:health@1',
			field: 'warning',
			equals: false,
			timeoutMs: STORE_TIMEOUT_MS
		});
	});

	it('puts a fixture in its test library', async () => {
		const copies = await app.inspect.call('load_fixtures', { names: [FIXTURE] });

		assert.ok(isFixtureCopies(copies), JSON.stringify(copies));
		assert.deepEqual(
			copies.files.map((file) => path.relative(app.dataDir, file)),
			[path.join('test-library', FIXTURE)]
		);
		assert.deepEqual(
			await readFile(copies.files[0]),
			await readFile(path.join(FIXTURES_DIR, FIXTURE))
		);
	});

	it('publishes a setting that is changed over IPC to the store', async () => {
		await app.inspect.call('rpc', {
			command: 'settings_set',
			args: { key: 'audio.bufferFrames', value: 512 }
		});

		await app.inspect.call('wait_for', {
			instance: 'host',
			interface: 'streamline:settings@1',
			field: 'audio.bufferFrames',
			equals: 512,
			timeoutMs: STORE_TIMEOUT_MS
		});
	});
});
