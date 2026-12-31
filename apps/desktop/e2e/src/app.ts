import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdtemp, rm } from 'node:fs/promises';
import { createServer, type AddressInfo, type Server } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { DISCOVERY_FILE, DevInspect } from './dev-inspect.ts';
import { killGroup, liveLeaders } from './process-groups.ts';
import { waitUntil } from './wait.ts';
import { Session } from './webdriver.ts';

export const repoRoot = path.resolve(import.meta.dirname, '../../../..');
export const targetDir = process.env.CARGO_TARGET_DIR ?? path.join(repoRoot, 'target');
export const appPath = path.join(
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
	/** Picks the ports of `tauri-driver` and of its native driver. A test passes one that hands out a taken port. */
	pickPorts?: () => Promise<number[]>;
	/** The program the driver starts in place of the app. A test passes one that takes a port of the app. */
	application?: string;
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
export const twoFreePorts = async (): Promise<number[]> => {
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
	/** Rejects when `tauri-driver` exits, or when its output says that a port was taken. */
	failed: Promise<never>;
	stop: () => Promise<void>;
}

const START_ATTEMPTS = 3;
const SETTLE_MS = 300;
/**
 * What WebKit says, on Linux, when two runs got the same port:
 * - WebKitWebDriver did not get its port. It exits, and `tauri-driver` runs on, forwarding to
 *   whoever has the port.
 * - The app did not get the port of its inspector, which WebKitWebDriver picks and lets go of
 *   before the app listens on it. The app's session then goes to whoever has the port.
 * - The driver of another app got into this one, which takes the session away from its own driver.
 */
const PORT_TAKEN_LINES = [
	'Unable to listen for HTTP server',
	'Failed to start remote inspector server',
	'WebKitWebContext already has an active automation session'
];

class TakenPortError extends Error {}

const startError = (err: unknown, driverOutput: string): Error => {
	const message = `${err instanceof Error ? err.message : err}\ntauri-driver said:\n${driverOutput}`;
	return new (err instanceof TakenPortError ? TakenPortError : Error)(message, { cause: err });
};

/**
 * The driver is the leader of a process group of its own, with the native driver and the app in
 * it. Every stop kills the whole group, also when the driver itself has exited: tauri-driver exits
 * without a word when its port is taken, and leaves the native driver running.
 */
const spawnDriver = async (
	environment: NodeJS.ProcessEnv,
	pickPorts: () => Promise<number[]>
): Promise<Driver> => {
	const [port, nativePort] = await pickPorts();
	const driverProcess = spawn(
		'tauri-driver',
		['--port', String(port), '--native-port', String(nativePort)],
		{
			env: environment,
			stdio: ['ignore', 'pipe', 'pipe'],
			detached: process.platform !== 'win32'
		}
	);
	liveLeaders.add(driverProcess);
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
			reject(new TakenPortError(`tauri-driver exited with ${code ?? signal} before it was ready`))
		);
		driverProcess.stderr.on('data', () => {
			if (PORT_TAKEN_LINES.some((line) => output.includes(line))) {
				reject(new TakenPortError('a port was taken'));
			}
		});
	});
	const stop = async () => {
		killGroup(driverProcess);
		await exited;
		liveLeaders.delete(driverProcess);
	};
	const url = `http://127.0.0.1:${port}`;
	// Another run may have taken a port since twoFreePorts found it free. Then ours exits, or says so,
	// within a few milliseconds, but the status of the other one is already answering. So ours has to
	// outlive the first answer by SETTLE_MS.
	const ready = waitUntil('tauri-driver', async () => {
		// A stopped driver ends the polls, which would keep the test file running.
		if (!liveLeaders.has(driverProcess)) return true;
		const response = await fetch(`${url}/status`, { signal: AbortSignal.timeout(2000) });
		return response.ok && !hasExited;
	});
	try {
		await Promise.race([ready, failed]);
		await Promise.race([sleep(SETTLE_MS), failed]);
	} catch (err) {
		await stop();
		throw startError(err, output);
	}
	return { url, output: () => output, failed, stop };
};

interface Started {
	driver: Driver;
	ui: Session;
	inspect: DevInspect;
}

interface StartParts {
	environment: NodeJS.ProcessEnv;
	pickPorts: () => Promise<number[]>;
	application: string;
	args: string[];
	dataDir: string;
}

const startOnce = async ({
	environment,
	pickPorts,
	application,
	args,
	dataDir
}: StartParts): Promise<Started> => {
	await rm(path.join(dataDir, DISCOVERY_FILE), { force: true });
	const driver = await spawnDriver(environment, pickPorts);
	let inspect: DevInspect | undefined;
	try {
		const ui = await Promise.race([Session.create(driver.url, application, args), driver.failed]);
		inspect = await DevInspect.connect(dataDir);
		// The driver of another app with the same inspector port gets into this one within this time.
		await Promise.race([sleep(SETTLE_MS), driver.failed]);
		return { driver, ui, inspect };
	} catch (err) {
		inspect?.close();
		// The session is not closed first: with a taken port it can be the one of another app.
		await driver.stop();
		throw startError(err, driver.output());
	}
};

/** When a port was taken, all of it starts again, on other ports. */
const startOnFreePorts = async (parts: StartParts): Promise<Started> => {
	for (let attempt = 1; ; attempt++) {
		try {
			return await startOnce(parts);
		} catch (err) {
			if (!(err instanceof TakenPortError) || attempt === START_ATTEMPTS) throw err;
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
	dataDir: givenDataDir,
	pickPorts = twoFreePorts,
	application = appPath
}: StartOptions = {}): Promise<RunningApp> => {
	if (!existsSync(appPath)) {
		throw new Error(
			`${appPath} does not exist: build it with pnpm --filter @streamline/desktop-e2e build-app`
		);
	}
	const dataDir = givenDataDir ?? (await mkdtemp(path.join(tmpdir(), 'streamline-e2e-')));
	let started: Started | undefined;
	const stop = async ({ keepData = false }: { keepData?: boolean } = {}) => {
		started?.inspect.close();
		await started?.ui.close().catch(() => {});
		await started?.driver.stop();
		if (givenDataDir === undefined && !keepData) {
			await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
		}
	};
	try {
		started = await startOnFreePorts({
			environment: appEnvironment(dataDir, environment),
			pickPorts,
			application,
			args,
			dataDir
		});
	} catch (err) {
		await stop();
		throw new Error(`the app did not start: ${err}`, { cause: err });
	}
	return { ui: started.ui, inspect: started.inspect, dataDir, stop };
};

export type AppWithoutDriver = Pick<RunningApp, 'inspect' | 'dataDir' | 'stop'>;

/**
 * Starts the app as a user does, for a test of the start itself: WebDriver waits for the page. It is
 * back once dev-inspect listens. `meanwhile` runs from the first moment, with the data folder.
 */
export const startWithoutDriver = async (
	environment: Record<string, string>,
	meanwhile?: (dataDir: string) => Promise<void>
): Promise<AppWithoutDriver> => {
	const dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
	const appProcess = spawn(appPath, [], {
		env: appEnvironment(dataDir, environment),
		stdio: 'ignore',
		detached: process.platform !== 'win32'
	});
	liveLeaders.add(appProcess);
	const exited = new Promise((resolve) => appProcess.once('exit', resolve).once('error', resolve));
	let inspect: DevInspect | undefined;
	const stop = async () => {
		inspect?.close();
		killGroup(appProcess);
		await exited;
		liveLeaders.delete(appProcess);
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	};
	try {
		[inspect] = await Promise.all([DevInspect.connect(dataDir), meanwhile?.(dataDir)]);
	} catch (err) {
		await stop();
		throw err;
	}
	return { inspect, dataDir, stop };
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
