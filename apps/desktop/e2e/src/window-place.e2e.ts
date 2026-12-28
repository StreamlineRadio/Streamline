import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { after, afterEach, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { waitUntil } from './wait.ts';
import type { WindowRect } from './webdriver.ts';
import { appProcessIds } from './webprocess.ts';

const ENVIRONMENT = { STREAMLINE_AUDIO_BACKEND: 'null' };
const PLACE_KEY = 'mainWindow.place';
/** The app reads a window a second after it changed, so by now it has kept what it shows. */
const READ_SETTLED_MS = 1_500;
const RESTARTS = 5;
const RESTARTS_TIMEOUT_MS = 180_000;

interface KeptPlace {
	normal: {
		position: { x: number; y: number };
		size: { width: number; height: number };
	};
	maximized: boolean;
	screens: { bounds: WindowRect; scale: number }[];
}

describe('the size and place of the main window, in the real app', () => {
	let dataDir: string;
	let app: RunningApp | undefined;
	let defaultSize: { width: number; height: number };

	const inDatabase = <T>(use: (database: DatabaseSync) => T): T => {
		const database = new DatabaseSync(path.join(dataDir, 'streamline.db'));
		try {
			return use(database);
		} finally {
			database.close();
		}
	};

	const keptPlace = (): KeptPlace | undefined =>
		inDatabase((database) => {
			const row = database.prepare('SELECT value FROM settings WHERE key = ?').get(PLACE_KEY);
			return row && (JSON.parse(String(row.value)) as KeptPlace);
		});

	const keep = (value: string) =>
		inDatabase((database) =>
			database.prepare('UPDATE settings SET value = ? WHERE key = ?').run(value, PLACE_KEY)
		);

	const start = async () => {
		app = await startApp({ environment: ENVIRONMENT, dataDir });
		await sleep(READ_SETTLED_MS);
	};

	const appIsGone = () =>
		waitUntil('the app to be gone', async () => (await appProcessIds(dataDir)).length === 0);

	/** Closes the window as its close button does, which quits the app. */
	const close = async () => {
		await app!.inspect.call('close_main_window');
		await appIsGone();
		await app!.stop();
		app = undefined;
	};

	const windowRect = () => app!.ui.windowRect();

	const screenSize = () =>
		app!.ui.executeScript<{ width: number; height: number }>(
			'return { width: screen.width, height: screen.height };'
		);

	/** A place that fits on the screen of the run, and that no new window gets. */
	const placeAt = async (x: number, y: number): Promise<WindowRect> => {
		const screen = await screenSize();
		return {
			x,
			y,
			width: Math.min(900, screen.width - 160),
			height: Math.min(600, screen.height - 200)
		};
	};

	before(async () => {
		dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
	});

	// A test that failed leaves its app running, and the next one would only hand over to it.
	afterEach(async () => {
		await app?.stop();
		app = undefined;
		await appIsGone();
	});

	after(async () => {
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	it(
		'opens a moved and resized window there again, restart after restart',
		{ timeout: RESTARTS_TIMEOUT_MS },
		async () => {
			await start();
			const { width, height } = await windowRect();
			defaultSize = { width, height };
			const moved = await placeAt(60, 90);
			await app!.ui.setWindowRect(moved);
			await close();

			for (let restart = 1; restart <= RESTARTS; restart++) {
				await start();
				assert.deepEqual(await windowRect(), moved, `after restart ${restart}`);
				await close();
			}
		}
	);

	it('has kept the place of a window when the app is killed', async () => {
		await start();
		const moved = await placeAt(110, 130);
		await app!.ui.setWindowRect(moved);
		await waitUntil('the place to be kept', async () => {
			const { position } = keptPlace()!.normal;
			return position.x === moved.x && position.y === moved.y;
		});
		for (const processId of await appProcessIds(dataDir)) process.kill(processId, 'SIGKILL');
		await appIsGone();
		await app!.stop();

		await start();

		assert.deepEqual(await windowRect(), moved);
		await close();
	});

	it('opens fully on the screen when the screen it was on is gone', async () => {
		const place = keptPlace()!;
		place.normal.position = { x: 20_000, y: 20_000 };
		place.screens = [{ bounds: { x: 20_000, y: 20_000, width: 2560, height: 1440 }, scale: 1 }];
		keep(JSON.stringify(place));

		await start();
		const screen = await screenSize();
		const { x, y, width, height } = await windowRect();

		assert.ok(x >= 0 && x + width <= screen.width, `x ${x}, ${width} wide`);
		assert.ok(y >= 0 && y + height <= screen.height, `y ${y}, ${height} high`);
		assert.deepEqual({ width, height }, place.normal.size);
		await close();
	});

	it('opens at the default size when the kept value is damaged', async () => {
		keep('{"normal":');

		await start();
		const { width, height } = await windowRect();

		assert.deepEqual({ width, height }, defaultSize);
		await close();
		assert.deepEqual(keptPlace()?.normal.size, defaultSize);
	});

	// A window manager puts a new window on one screen, also one that opens maximized, and would
	// take that for the place to go back to. Without one, or with one screen, it is skipped.
	it(
		'goes back to a place over two screens after maximized restarts',
		{ timeout: RESTARTS_TIMEOUT_MS },
		async (context) => {
			await start();
			const [, second] = keptPlace()!
				.screens.map(({ bounds }) => bounds)
				.sort((left, right) => left.x - right.x);
			if (!second) {
				await close();
				context.skip('needs a window manager and two screens side by side');
				return;
			}
			const overBoth = { x: second.x - 300, y: second.y + 100, width: 900, height: 600 };
			await app!.ui.setWindowRect(overBoth);
			await sleep(READ_SETTLED_MS);
			await app!.ui.maximizeWindow();
			await sleep(READ_SETTLED_MS);
			await close();

			for (let restart = 1; restart <= 2; restart++) {
				await start();
				const { maximized, normal } = keptPlace()!;
				assert.deepEqual(
					{ maximized, position: normal.position },
					{ maximized: true, position: { x: overBoth.x, y: overBoth.y } },
					`after restart ${restart}`
				);
				await close();
			}

			await start();
			await app!.ui.restoreWindow();
			await sleep(READ_SETTLED_MS);

			assert.deepEqual(await windowRect(), overBoth);
			await close();
		}
	);
});
