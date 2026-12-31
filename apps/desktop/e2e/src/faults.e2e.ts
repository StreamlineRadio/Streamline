import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { DevInspect } from './dev-inspect.ts';
import { assertNothingWentWrong, readStats } from './health.ts';
import { waitUntil } from './wait.ts';

const STALL_MS = 10_000;
const STORE_TIMEOUT_MS = 10_000;
const SHELL_TIMEOUT_MS = 30_000;
const PUBLISHES_DURING_STALL = 3;
/** Well inside the stall: three publishes take about 3 s, and a stalled sampler would take the whole stall. */
const PUBLISHES_TIMEOUT_MS = 6_000;
const MENU_BAR_TIMEOUT_MS = 2_000;

/** A WebDriver call that waits for a stalled thread would take its own 60 s to fail. */
const within = async <T>(promise: Promise<T>, timeoutMs: number, what: string): Promise<T> => {
	let timer: NodeJS.Timeout | undefined;
	const timedOut = new Promise<never>((_, reject) => {
		timer = setTimeout(
			() => reject(new Error(`${what} did not answer within ${timeoutMs} ms`)),
			timeoutMs
		);
	});
	try {
		return await Promise.race([promise, timedOut]);
	} finally {
		clearTimeout(timer);
	}
};

/** Waits until the store has published a few more times, which the health sampler does every second. */
const waitForPublishes = async (probe: DevInspect): Promise<void> => {
	const { storeSeq: storeSeqBefore } = await readStats(probe);
	await waitUntil(
		`${PUBLISHES_DURING_STALL} more publishes of the store`,
		async () => (await readStats(probe)).storeSeq >= storeSeqBefore + PUBLISHES_DURING_STALL,
		PUBLISHES_TIMEOUT_MS
	);
};

/** Stalls from inside the app stay inside it: what the app has to keep doing, it keeps doing. */
describe('the app under fault injection', () => {
	let app: RunningApp;
	/** A second connection: dev-inspect answers a connection one call at a time, so a call that waits holds up the next. */
	let probe: DevInspect;

	before(
		async () => {
			app = await startApp({ environment: { STREAMLINE_AUDIO_BACKEND: 'null' } });
			probe = await DevInspect.connect(app.dataDir);
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		probe?.close();
		await app?.stop();
	});

	it('keeps publishing to the store while the main thread is stalled for 10 s', async () => {
		await app.inspect.call('stall_main_thread', { ms: STALL_MS });
		// A command runs on the main thread, so it can't answer before the stall is over.
		let answered = false;
		const version = app.inspect.call('rpc', { command: 'app_version' }).finally(() => {
			answered = true;
		});

		await waitForPublishes(probe);

		assert.equal(answered, false, 'the main thread was not stalled');
		assert.equal(typeof (await version), 'string');
		assertNothingWentWrong((await readStats(probe)).health);
	});

	it('keeps publishing to the store and the window responsive while the DB writer is stalled for 10 s', async () => {
		await app.inspect.call('stall_db_writer', { ms: STALL_MS });
		// A setting is committed before the store publishes it, and the commit waits behind the stall.
		let answered = false;
		const change = app.inspect
			.call('rpc', { command: 'settings_set', args: { key: 'audio.bufferFrames', value: 512 } })
			.finally(() => {
				answered = true;
			});

		await waitForPublishes(probe);
		assert.equal(
			await within(app.ui.text('[role="menubar"]'), MENU_BAR_TIMEOUT_MS, 'the window'),
			'Settings View Modules Help'
		);

		assert.equal(answered, false, 'the DB writer was not stalled');
		await change;
		await probe.call('wait_for', {
			instance: 'host',
			interface: 'streamline:settings@1',
			field: 'audio.bufferFrames',
			equals: 512,
			timeoutMs: STORE_TIMEOUT_MS
		});
		assertNothingWentWrong((await readStats(probe)).health);
	});
});
