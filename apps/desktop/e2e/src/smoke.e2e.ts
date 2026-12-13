import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { assertNothingWentWrong, readStats } from './health.ts';
import { waitUntil } from './wait.ts';

const FIXTURES_DIR = path.resolve(import.meta.dirname, '../../../../fixtures/audio');
const FIXTURE = 'wav.wav';
const STORE_TIMEOUT_MS = 10_000;
const SHELL_TIMEOUT_MS = 30_000;

const isFixtureCopies = (value: unknown): value is { files: string[] } =>
	isRecord(value) &&
	Array.isArray(value.files) &&
	value.files.every((file) => typeof file === 'string');

describe('the app', () => {
	let app: RunningApp;

	before(
		async () => {
			app = await startApp({ environment: { STREAMLINE_AUDIO_BACKEND: 'null' } });
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
	});

	it('shows the shell in the main window', async () => {
		await waitUntil(
			'the heading',
			async () => (await app.ui.text('h1')) === 'Streamline',
			SHELL_TIMEOUT_MS
		);
	});

	it('runs the engine on the null backend without an output device', async () => {
		const engine = await waitUntil(
			'the engine to render',
			async () => {
				const stats = await app.inspect.call('stats');
				return isRecord(stats) && isRecord(stats.engine) && Number(stats.engine.blocks) > 0
					? stats.engine
					: false;
			},
			STORE_TIMEOUT_MS
		);

		assert.equal(engine.outputDevice, null);
		await assert.rejects(
			app.inspect.call('drop_device', { id: 'alsa:hw:0,0' }),
			/the null backend has no output devices/
		);
		assert.equal(await app.inspect.call('slow_sink', { kbps: 32 }), null);
		assert.equal(await app.inspect.call('slow_sink', { kbps: null }), null);
	});

	it('puts a fixture in its test library', async () => {
		const copies = await app.inspect.call('load_fixtures', { names: [FIXTURE] });

		assert.ok(isFixtureCopies(copies), JSON.stringify(copies));
		assert.deepEqual(
			copies.files.map((file) => path.relative(app.dataDir, file)),
			[path.join('test-library', FIXTURE)]
		);
		const copy = await readFile(copies.files[0]);
		assert.ok(copy.equals(await readFile(path.join(FIXTURES_DIR, FIXTURE))));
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

	it('stays healthy', async () => {
		const first = await readStats(app.inspect);
		// Once the settings are in, the store only changes when the health sampler publishes.
		const later = await waitUntil(
			'the store to publish again',
			async () => {
				const stats = await readStats(app.inspect);
				return stats.storeSeq !== first.storeSeq && stats;
			},
			STORE_TIMEOUT_MS
		);

		assertNothingWentWrong(later.health);
	});
});
