import assert from 'node:assert/strict';
import { afterEach, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startWithoutDriver, type AppWithoutDriver } from './app.ts';
import { assertNothingWentWrong, readStats } from './health.ts';
import { waitUntil } from './wait.ts';
import { killWebProcesses, webProcessIds } from './webprocess.ts';

const SHELL_TIMEOUT_MS = 15_000;
/** Longer than a test waits, so a page that only comes in after the last draw is too late. */
const KEEP_DRAWING = { STREAMLINE_KEEP_DRAWING_MS: '30000' };
const PATIENCE_SECONDS = 4;
const HOLD_ATTEMPTS = 5;

/** Only WebKitGTK draws a page in this way, and only there the app can start its web process again. */
describe('the page of the main window', { skip: process.platform !== 'linux' }, () => {
	let app: AppWithoutDriver | undefined;

	const stop = async () => {
		await app?.stop();
		app = undefined;
	};

	const start = async (
		environment: Record<string, string>,
		meanwhile?: (dataDir: string) => Promise<void>
	): Promise<AppWithoutDriver> => {
		app = await startWithoutDriver({ STREAMLINE_AUDIO_BACKEND: 'null', ...environment }, meanwhile);
		return app;
	};

	/** Starts the app and stops its web process, with SIGSTOP, before it has loaded the page. */
	const startAndHold = async (): Promise<{ running: AppWithoutDriver; held: number }> => {
		for (let attempt = 1; attempt <= HOLD_ATTEMPTS; attempt++) {
			let held = 0;
			const running = await start(
				{ STREAMLINE_PAGE_PATIENCE_SECONDS: String(PATIENCE_SECONDS) },
				async (dataDir) => {
					while (held === 0) [held = 0] = await webProcessIds(dataDir);
					process.kill(held, 'SIGSTOP');
				}
			);
			const timings = await running.inspect.call<{ pageLoadMs: number | null }>('load_timings');
			if (timings.pageLoadMs === null) return { running, held };
			await stop();
		}
		throw new Error(`the page had loaded before its web process stopped, ${HOLD_ATTEMPTS} times`);
	};

	const waitForShell = ({ inspect }: AppWithoutDriver) =>
		waitUntil(
			'the menu bar',
			() => inspect.call('eval', { script: `!!document.querySelector('[role="menubar"]')` }),
			SHELL_TIMEOUT_MS
		);

	afterEach(stop);

	it('comes up in a window that has to draw itself all the time', async () => {
		await waitForShell(await start(KEEP_DRAWING));
	});

	it('comes back at once when the web process crashes, and the engine goes on', async () => {
		const running = await start(KEEP_DRAWING);
		await waitForShell(running);

		assert.equal(await killWebProcesses(running.dataDir), 1);

		await waitUntil(
			'a new web process',
			async () => (await webProcessIds(running.dataDir)).length === 1
		);
		await waitForShell(running);
		assertNothingWentWrong((await readStats(running.inspect)).health);
	});

	it('gets another web process when it does not load, and the engine goes on', async () => {
		const { running, held } = await startAndHold();

		await waitForShell(running);

		assert.ok(!(await webProcessIds(running.dataDir)).includes(held), 'the same web process');
		assertNothingWentWrong((await readStats(running.inspect)).health);
	});

	it('keeps its web process when it only loads slowly', async () => {
		const { running, held } = await startAndHold();
		await sleep((PATIENCE_SECONDS / 2) * 1000);

		process.kill(held, 'SIGCONT');

		await waitForShell(running);
		assert.deepEqual(await webProcessIds(running.dataDir), [held]);
	});
});
