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
const DECK_INTERFACE = 'streamline:deck@1';

const isFixtureCopies = (value: unknown): value is { files: string[] } =>
	isRecord(value) &&
	Array.isArray(value.files) &&
	value.files.every((file) => typeof file === 'string');

describe('the app', () => {
	let app: RunningApp;
	let fixtureCopy: string;
	/** The Deck window of the first-run layout, whose id is that of its deck. */
	let deck: { instance: string; interface: string };

	const deckState = async (): Promise<Record<string, unknown>> => {
		const entries = await app.inspect.call<unknown>('store_dump');
		const entry = Array.isArray(entries)
			? entries.find(
					(candidate) =>
						isRecord(candidate) &&
						candidate.instance === deck.instance &&
						candidate.interface === deck.interface
				)
			: undefined;
		return isRecord(entry) && isRecord(entry.state) ? entry.state : {};
	};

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
			'the menu bar',
			async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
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

		assert.deepEqual(engine.outputDevices, []);
		assert.equal(engine.clock, 'timer');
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
		fixtureCopy = copies.files[0];
		const copy = await readFile(fixtureCopy);
		assert.ok(copy.equals(await readFile(path.join(FIXTURES_DIR, FIXTURE))));
	});

	it('plays the fixture on the deck of the first-run layout', async () => {
		const layout = await app.inspect.call<unknown>('rpc', { command: 'layout_active', args: {} });
		const deckWindow =
			isRecord(layout) && Array.isArray(layout.instances)
				? layout.instances.find(
						(instance) => isRecord(instance) && instance.moduleId === 'streamline.deck'
					)
				: undefined;
		assert.ok(isRecord(deckWindow) && typeof deckWindow.id === 'string', JSON.stringify(layout));
		deck = { instance: deckWindow.id, interface: DECK_INTERFACE };
		await app.inspect.call('drop_files', { paths: [fixtureCopy] });
		await app.inspect.call('rpc', {
			command: 'deck_load_file',
			args: { deckId: deck.instance, path: fixtureCopy, playNow: false }
		});
		await app.inspect.call('wait_for', {
			...deck,
			field: 'isReady',
			equals: true,
			timeoutMs: STORE_TIMEOUT_MS
		});
		assert.equal((await deckState()).isPlaying, false);

		await app.inspect.call('rpc', { command: 'deck_play', args: { deckId: deck.instance } });

		await app.inspect.call('wait_for', {
			...deck,
			field: 'isPlaying',
			equals: true,
			timeoutMs: STORE_TIMEOUT_MS
		});
		await waitUntil(
			'the position to move',
			async () => {
				const { isPlaying, position } = await deckState();
				return isPlaying === true && typeof position === 'number' && position > 0;
			},
			STORE_TIMEOUT_MS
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
