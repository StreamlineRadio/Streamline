import { spawn, type ChildProcess } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdtemp, rm } from 'node:fs/promises';
import { createServer, type AddressInfo, type Server } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { DISCOVERY_FILE, DevInspect } from './dev-inspect.ts';
import { waitUntil } from './wait.ts';
import { Session } from './webdriver.ts';

export const repoRoot = path.resolve(import.meta.dirname, '../../../..');
export const targetDir = process.env.CARGO_TARGET_DIR ?? path.join(repoRoot, 'target');
const appPath = path.join(
	targetDir,
	'debug',
	`streamline${process.platform === 'win32' ? '.exe' : ''}`
);

const OUTPUT_KEPT_CHARS = 20_000;
const SECOND_LAUNCH_TIMEOUT_MS = 30_000;

export interface StartOptions {
	/** More variables for the app, on top of the ones of this process. */
	environment?: Record<string, string>;
	/** The arguments that the app gets, such as the file that the user opens with it. */
	args?: string[];
	/**
	 * A data folder of the caller's, for a run that starts on the data of an earlier one. `stop`
	 * leaves it, and its data, where they are. Without one the run gets a new folder, which `stop`
	 * removes, unless it is called with `keepData`.
	 */
	dataDir?: string;
}

export interface RunningApp {
	/** The main window, through WebDriver. */
	ui: Session;
	/** The dev-inspect bridge of the app. */
	inspect: DevInspect;
	/** The folder the app keeps all its data in. It is new for every run, unless the caller gave one. */
	dataDir: string;
	/** Closes the app and removes its data, unless the caller gave the data folder or `keepData` is set. */
	stop: (options?: { keepData?: boolean }) => Promise<void>;
}

const listenOnFreePort = (): Promise<Server> =>
	new Promise((resolve, reject) => {
		const server = createServer();
		server.once('error', reject);
		server.listen(0, '127.0.0.1', () => resolve(server));
	});

/** Two free ports. Both are held until both are known, so they are never the same one. */
const twoFreePorts = async (): Promise<number[]> => {
	const servers = [await listenOnFreePort(), await listenOnFreePort()];
	const ports = servers.map((server) => (server.address() as AddressInfo).port);
	await Promise.all(servers.map((server) => new Promise((resolve) => server.close(resolve))));
	return ports;
};

/**
 * The data folder is the run's own: `variables` can't point a run at another one. The window opens
 * behind the active window, without focus, unless this process or `variables` set
 * `STREAMLINE_START_IN_BACKGROUND`.
 */
export const appEnvironment = (
	dataDir: string,
	variables: Record<string, string> = {}
): NodeJS.ProcessEnv => ({
	STREAMLINE_START_IN_BACKGROUND: '1',
	...process.env,
	...variables,
	STREAMLINE_DATA_DIR: dataDir
});

interface Driver {
	url: string;
	output: () => string;
	stop: () => Promise<void>;
}

const DRIVER_START_ATTEMPTS = 3;
const DRIVER_SETTLE_MS = 300;

class DriverExitedError extends Error {}

const liveDrivers = new Set<ChildProcess>();

const killGroup = (driverProcess: ChildProcess): void => {
	if (driverProcess.pid === undefined) return;
	try {
		if (process.platform === 'win32') driverProcess.kill();
		else process.kill(-driverProcess.pid, 'SIGTERM');
	} catch (err) {
		if ((err as NodeJS.ErrnoException).code !== 'ESRCH') throw err;
	}
};

const killLiveDrivers = (): void => liveDrivers.forEach(killGroup);

process.once('exit', killLiveDrivers);
for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP'] as const) {
	process.once(signal, () => {
		killLiveDrivers();
		process.kill(process.pid, signal);
	});
}

/**
 * The driver is the leader of a process group of its own, with the native driver and the app in
 * it. Every stop kills the whole group, also when the driver itself has exited: tauri-driver exits
 * without a word when its port is taken, and leaves the native driver running.
 */
const spawnDriver = async (environment: NodeJS.ProcessEnv): Promise<Driver> => {
	const [port, nativePort] = await twoFreePorts();
	const driverProcess = spawn(
		'tauri-driver',
		['--port', String(port), '--native-port', String(nativePort)],
		{
			env: environment,
			stdio: ['ignore', 'pipe', 'pipe'],
			detached: process.platform !== 'win32'
		}
	);
	liveDrivers.add(driverProcess);
	let output = '';
	for (const stream of [driverProcess.stdout, driverProcess.stderr]) {
		stream.on('data', (chunk) => (output = (output + chunk).slice(-OUTPUT_KEPT_CHARS)));
	}
	let hasExited = false;
	const exited = new Promise<void>((resolve) => {
		driverProcess.once('exit', () => {
			hasExited = true;
			resolve();
		});
		driverProcess.once('error', () => resolve());
	});
	const failed = new Promise<never>((_, reject) => {
		driverProcess.once('error', (err) =>
			reject(
				new Error(`cannot start tauri-driver (cargo install tauri-driver --locked): ${err.message}`)
			)
		);
		driverProcess.once('exit', (code, signal) =>
			reject(
				new DriverExitedError(`tauri-driver exited with ${code ?? signal} before it was ready`)
			)
		);
	});
	const stop = async () => {
		killGroup(driverProcess);
		await exited;
		liveDrivers.delete(driverProcess);
	};
	const url = `http://127.0.0.1:${port}`;
	// Another run's driver may have taken the port since twoFreePorts found it free. Then ours exits
	// within a few milliseconds, but the status of the other one is already answering. So ours has to
	// outlive the first answer by DRIVER_SETTLE_MS.
	const ready = waitUntil('tauri-driver', async () => {
		const response = await fetch(`${url}/status`, { signal: AbortSignal.timeout(2000) });
		return response.ok && !hasExited;
	});
	try {
		await Promise.race([ready, failed]);
		await Promise.race([sleep(DRIVER_SETTLE_MS), failed]);
	} catch (err) {
		await stop();
		const message = `${err instanceof Error ? err.message : err}\ntauri-driver said:\n${output}`;
		throw new (err instanceof DriverExitedError ? DriverExitedError : Error)(message, {
			cause: err
		});
	}
	return { url, output: () => output, stop };
};

const startDriver = async (environment: NodeJS.ProcessEnv): Promise<Driver> => {
	for (let attempt = 1; ; attempt++) {
		try {
			return await spawnDriver(environment);
		} catch (err) {
			if (!(err instanceof DriverExitedError) || attempt === DRIVER_START_ATTEMPTS) throw err;
		}
	}
};

/**
 * Starts the debug build of the app under tauri-driver, with a data folder of its own, and
 * connects to it by WebDriver and by dev-inspect. The build has to have its UI built in:
 * `pnpm --filter @streamline/desktop-e2e build-app`.
 */
export const startApp = async ({
	environment,
	args = [],
	dataDir: givenDataDir
}: StartOptions = {}): Promise<RunningApp> => {
	if (!existsSync(appPath)) {
		throw new Error(
			`${appPath} does not exist: build it with pnpm --filter @streamline/desktop-e2e build-app`
		);
	}
	const dataDir = givenDataDir ?? (await mkdtemp(path.join(tmpdir(), 'streamline-e2e-')));
	let driver: Driver | undefined;
	let ui: Session | undefined;
	let inspect: DevInspect | undefined;
	const stop = async ({ keepData = false }: { keepData?: boolean } = {}) => {
		inspect?.close();
		await ui?.close().catch(() => {});
		await driver?.stop();
		if (givenDataDir === undefined && !keepData) {
			await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
		}
	};
	try {
		await rm(path.join(dataDir, DISCOVERY_FILE), { force: true });
		driver = await startDriver(appEnvironment(dataDir, environment));
		ui = await Session.create(driver.url, appPath, args);
		inspect = await DevInspect.connect(dataDir);
	} catch (err) {
		const driverOutput = driver ? `\ntauri-driver said:\n${driver.output()}` : '';
		await stop();
		throw new Error(`the app did not start: ${err}${driverOutput}`, { cause: err });
	}
	return { ui, inspect, dataDir, stop };
};

export interface SecondLaunch {
	/** Null when the process was killed. */
	exitCode: number | null;
	output: string;
}

/**
 * Starts the app again on the data folder of a running one, as a double-click on a file or a
 * link does, and waits for it to exit. `cwd` is the folder it runs in, which a relative path in
 * `args` is relative to.
 */
export const launchAgain = (dataDir: string, args: string[], cwd: string): Promise<SecondLaunch> =>
	new Promise((resolve, reject) => {
		const launch = spawn(appPath, args, {
			cwd,
			env: appEnvironment(dataDir),
			stdio: ['ignore', 'pipe', 'pipe']
		});
		let output = '';
		for (const stream of [launch.stdout, launch.stderr]) {
			stream.on('data', (chunk) => (output = (output + chunk).slice(-OUTPUT_KEPT_CHARS)));
		}
		const timer = setTimeout(() => {
			launch.kill();
			reject(
				new Error(`the second launch did not exit in ${SECOND_LAUNCH_TIMEOUT_MS} ms\n${output}`)
			);
		}, SECOND_LAUNCH_TIMEOUT_MS);
		launch.once('error', (err) => {
			clearTimeout(timer);
			reject(err);
		});
		launch.once('exit', (exitCode) => {
			clearTimeout(timer);
			resolve({ exitCode, output });
		});
	});
