import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import path from 'node:path';
import { afterEach, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startWithoutDriver, type AppWithoutDriver } from './app.ts';
import { assertNothingWentWrong, readStats } from './health.ts';
import { packModule } from './module-package.ts';
import { waitUntil } from './wait.ts';
import { killWebProcesses, webProcessIds } from './webprocess.ts';

const SHELL_TIMEOUT_MS = 15_000;
/** Longer than a test waits, so a page that only comes in after the last draw is too late. */
const KEEP_DRAWING = { STREAMLINE_KEEP_DRAWING_MS: '30000' };
const LITTLE_PATIENCE = { STREAMLINE_PAGE_PATIENCE_SECONDS: '4' };
const HOLD_ATTEMPTS = 5;
const BUSY = 'com.example.busy';
/** Computes for a tenth of the time, as one that draws a meter. */
const BUSY_SCRIPT = `setInterval(() => {
	const end = performance.now() + 10;
	while (performance.now() < end);
}, 100);`;

const LAYOUT_WITH_BUSY = {
	id: 'e2e',
	name: 'E2E',
	isActive: true,
	createdAt: 0,
	updatedAt: 0,
	instances: [
		{
			id: 'busy-1',
			moduleId: BUSY,
			title: '',
			x: 16,
			y: 16,
			width: 420,
			height: 240,
			zIndex: 1,
			minimized: false,
			settingsJson: '{}'
		}
	]
};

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
	const startAndHold = async (
		environment: Record<string, string>
	): Promise<{ running: AppWithoutDriver; held: number }> => {
		for (let attempt = 1; attempt <= HOLD_ATTEMPTS; attempt++) {
			let held = 0;
			const running = await start(environment, async (dataDir) => {
				while (held === 0) [held = 0] = await webProcessIds(dataDir);
				process.kill(held, 'SIGSTOP');
			});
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

	/** Opens a module that keeps computing, in a window of its own, and gives its web process. */
	const openABusyWindow = async ({ inspect, dataDir }: AppWithoutDriver): Promise<number> => {
		const mainIds = await webProcessIds(dataDir);
		const packageFile = path.join(dataDir, 'busy.slplugin');
		await writeFile(packageFile, packModule(BUSY, { 'index.js': BUSY_SCRIPT }));
		await inspect.call('load_module', { path: packageFile });
		await inspect.call('rpc', { command: 'layout_save', args: { layout: LAYOUT_WITH_BUSY } });
		await inspect.call('pop_out_module', { instanceId: 'busy-1', moduleId: BUSY });
		return waitUntil('the web process of its window', async () =>
			(await webProcessIds(dataDir)).find((id) => !mainIds.includes(id))
		);
	};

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
		const { running, held } = await startAndHold(LITTLE_PATIENCE);

		await waitForShell(running);

		assert.ok(!(await webProcessIds(running.dataDir)).includes(held), 'the same web process');
		assertNothingWentWrong((await readStats(running.inspect)).health);
	});

	it('gets another web process also beside a window that keeps computing', async () => {
		const running = await start(LITTLE_PATIENCE);
		await waitForShell(running);
		const busyId = await openABusyWindow(running);
		const crashesAndComesBack = async () => {
			const ids = async () => (await webProcessIds(running.dataDir)).filter((id) => id !== busyId);
			const [crashed] = await ids();
			process.kill(crashed, 'SIGKILL');
			await waitUntil(
				'a new web process',
				async () => (await ids()).some((id) => id !== crashed),
				SHELL_TIMEOUT_MS
			);
			await waitForShell(running);
		};

		await crashesAndComesBack();
		// So shortly after the first time, only the watch opens the page again.
		await crashesAndComesBack();

		assert.ok((await webProcessIds(running.dataDir)).includes(busyId), 'the other window stays');
	});

	/** With the patience that users get, which is longer than a test may take. */
	it('keeps its web process when it only loads slowly', async () => {
		const { running, held } = await startAndHold({});
		await sleep(3000);

		process.kill(held, 'SIGCONT');

		await waitForShell(running);
		assert.deepEqual(await webProcessIds(running.dataDir), [held]);
	});
});
