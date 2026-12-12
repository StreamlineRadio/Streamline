import { spawn, type ChildProcess } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdtemp, rm } from 'node:fs/promises';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { DevInspect } from './dev-inspect.ts';
import { waitUntil } from './wait.ts';
import { Session } from './webdriver.ts';

const repoRoot = path.resolve(import.meta.dirname, '../../../..');
const targetDir = process.env.CARGO_TARGET_DIR ?? path.join(repoRoot, 'target');
const appPath = path.join(
	targetDir,
	'debug',
	`streamline${process.platform === 'win32' ? '.exe' : ''}`
);

const OUTPUT_KEPT_CHARS = 20_000;

export interface RunningApp {
	/** The main window, through WebDriver. */
	ui: Session;
	/** The dev-inspect bridge of the app. */
	inspect: DevInspect;
	/** The folder the app keeps all its data in. It is new for every run. */
	dataDir: string;
	/** Closes the app and removes its data. */
	stop: () => Promise<void>;
}

const freePort = (): Promise<number> =>
	new Promise((resolve, reject) => {
		const server = createServer();
		server.once('error', reject);
		server.listen(0, '127.0.0.1', () => {
			const address = server.address();
			const port = typeof address === 'object' && address ? address.port : 0;
			server.close(() => resolve(port));
		});
	});

interface Driver {
	url: string;
	output: () => string;
	stop: () => Promise<void>;
}

const startDriver = async (dataDir: string): Promise<Driver> => {
	const port = await freePort();
	const nativePort = await freePort();
	const driverProcess = spawn(
		'tauri-driver',
		['--port', String(port), '--native-port', String(nativePort)],
		{
			env: { ...process.env, STREAMLINE_DATA_DIR: dataDir },
			stdio: ['ignore', 'pipe', 'pipe'],
			detached: process.platform !== 'win32'
		}
	);
	let output = '';
	for (const stream of [driverProcess.stdout, driverProcess.stderr]) {
		stream.on('data', (chunk) => (output = (output + chunk).slice(-OUTPUT_KEPT_CHARS)));
	}
	const exited = new Promise<void>((resolve) => {
		driverProcess.once('exit', () => resolve());
		driverProcess.once('error', () => resolve());
	});
	const spawnFailed = new Promise<never>((_, reject) =>
		driverProcess.once('error', (err) =>
			reject(
				new Error(`cannot start tauri-driver (cargo install tauri-driver --locked): ${err.message}`)
			)
		)
	);
	process.once('exit', () => killGroup(driverProcess));
	const url = `http://127.0.0.1:${port}`;
	const ready = waitUntil('tauri-driver', () =>
		fetch(`${url}/status`).then((response) => response.ok)
	);
	await Promise.race([ready, spawnFailed]).catch(async (err) => {
		await stopProcess(driverProcess, exited);
		throw new Error(`${err.message}\ntauri-driver said:\n${output}`, { cause: err });
	});
	return { url, output: () => output, stop: () => stopProcess(driverProcess, exited) };
};

/** Takes the driver's whole process group with it: the native driver, and the app if it is still open. */
const stopProcess = async (driverProcess: ChildProcess, exited: Promise<void>): Promise<void> => {
	killGroup(driverProcess);
	await exited;
};

const killGroup = (driverProcess: ChildProcess): void => {
	if (driverProcess.exitCode !== null || driverProcess.pid === undefined) return;
	if (process.platform === 'win32') driverProcess.kill();
	else process.kill(-driverProcess.pid, 'SIGTERM');
};

/**
 * Starts the debug build of the app under tauri-driver, with a data folder of its own, and
 * connects to it by WebDriver and by dev-inspect. The build has to have its UI built in:
 * `pnpm --filter @streamline/desktop-e2e build-app`.
 */
export const startApp = async (): Promise<RunningApp> => {
	if (!existsSync(appPath)) {
		throw new Error(
			`${appPath} does not exist: build it with pnpm --filter @streamline/desktop-e2e build-app`
		);
	}
	const dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
	let driver: Driver | undefined;
	let ui: Session | undefined;
	let inspect: DevInspect | undefined;
	const stop = async () => {
		inspect?.close();
		await ui?.close().catch(() => {});
		await driver?.stop();
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	};
	try {
		driver = await startDriver(dataDir);
		ui = await Session.create(driver.url, appPath);
		inspect = await DevInspect.connect(dataDir);
	} catch (err) {
		const driverOutput = driver ? `\ntauri-driver said:\n${driver.output()}` : '';
		await stop();
		throw new Error(`the app did not start: ${err}${driverOutput}`, { cause: err });
	}
	return { ui, inspect, dataDir, stop };
};
