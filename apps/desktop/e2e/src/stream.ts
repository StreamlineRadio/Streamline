import assert from 'node:assert/strict';
import { readdir, readFile } from 'node:fs/promises';
import path from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { DevInspect } from './dev-inspect.ts';
import { assertNothingWentWrong, readStats } from './health.ts';
import { Listener, mountIsLive, type Icecast } from './icecast.ts';
import { waitUntil } from './wait.ts';

const BITRATE_KBPS = 128;
export const BYTES_PER_SECOND = BITRATE_KBPS * 125;
const SHELL_TIMEOUT_MS = 30_000;
const LIVE_TIMEOUT_MS = 20_000;
const SAMPLE_INTERVAL_MS = 1_000;
/** A listener of a 128 kbps stream gets a chunk every few tens of milliseconds. */
export const MAX_GAP_MS = 1_000;
/** How far the bytes of a watch may be off the bitrate times the time, as a share of it. */
const RATE_TOLERANCE = 0.2;

/** `watchStall` stops watching this long before the stall ends, so what waits for it still waits. */
const STALL_MARGIN_MS = 1_000;

/** A mount of this run alone: the Rust tests use the same server. */
export const uniqueMount = (name: string): string => `/e2e-${name}-${process.pid}`;

const MAIN_ENCODER = 'main';

const callAppCommand = <T>(inspect: DevInspect, command: string, args: object): Promise<T> =>
	inspect.call<T>('rpc', { command, args });

/**
 * Stores the password of a saved encoder for this server, the way the window does. Without a
 * keychain, which CI has none of, it answers "Don't save", so the password stays in memory and
 * nothing reaches the disk.
 */
export const storePassword = async (
	inspect: DevInspect,
	{ host, port }: { host: string; port: number },
	password: string,
	encoderId = MAIN_ENCODER
): Promise<void> => {
	const store = () =>
		callAppCommand(inspect, 'secret_store', {
			encoderId,
			server: { host, port, tls: false },
			password
		});
	try {
		await store();
	} catch (err) {
		if (!String(err).includes('"noKeychain"')) throw err;
		await callAppCommand(inspect, 'secret_choose_fallback', { fallback: 'askAtStart' });
		await store();
	}
};

/** Removes the password from the keychain too, where a test must not leave one. */
export const deletePassword = (inspect: DevInspect, encoderId = MAIN_ENCODER): Promise<unknown> =>
	callAppCommand(inspect, 'secret_delete', { encoderId });

/** Saves an encoder that streams to `mount`, then its password, and starts it. */
export const startStream = async (
	inspect: DevInspect,
	icecast: Icecast,
	mount: string,
	password = icecast.sourcePassword,
	encoderId = MAIN_ENCODER
): Promise<void> => {
	await callAppCommand(inspect, 'encoder_save', {
		encoder: {
			name: encoderId,
			encoderId,
			bitrateKbps: BITRATE_KBPS,
			sampleRate: 48_000,
			channels: 2,
			host: icecast.host,
			port: icecast.port,
			tls: false,
			mount,
			publicListing: false
		}
	});
	await storePassword(inspect, icecast, password, encoderId);
	await callAppCommand(inspect, 'encoder_start', { encoderId });
};

/** What the app has logged so far. */
export const readLogs = async (dataDir: string): Promise<string> => {
	const logsDir = path.join(dataDir, 'logs');
	const files = await readdir(logsDir).catch((err: unknown) => {
		throw new Error(`the app has no logs folder at ${logsDir}`, { cause: err });
	});
	const logs = await Promise.all(
		files
			.filter((file) => file.endsWith('.log'))
			.map((file) => readFile(path.join(logsDir, file), 'utf8'))
	);
	assert.ok(logs.length > 0, `the logs folder ${logsDir} has no log file`);
	return logs.join('\n');
};

const waitUntilLive = (icecast: Icecast, mount: string): Promise<true> =>
	waitUntil(`${mount} to go live`, () => mountIsLive(icecast, mount), LIVE_TIMEOUT_MS);

export interface StreamingRun {
	app: RunningApp;
	/** A second connection: dev-inspect answers a connection one call at a time, so a call that waits holds up the next. */
	probe: DevInspect;
	/** Listens to the mount from the moment it is live. */
	listener: Listener;
}

/**
 * Starts the app, on the null backend unless `environment` says otherwise, and, once `beforeStream`
 * has run, an encoder that streams to `mount`, and listens to the mount when it is live.
 */
export const startStreaming = async (
	icecast: Icecast,
	mount: string,
	beforeStream: (app: RunningApp) => Promise<unknown> = async () => {},
	environment: Record<string, string> = { STREAMLINE_AUDIO_BACKEND: 'null' }
): Promise<StreamingRun> => {
	// Debug logs, the most the app writes, so that a password that leaks into one shows.
	const app = await startApp({ environment: { ...environment, RUST_LOG: 'debug' } });
	let probe: DevInspect | undefined;
	let listener: Listener | undefined;
	try {
		probe = await DevInspect.connect(app.dataDir);
		await waitUntil(
			'the menu bar',
			async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
			SHELL_TIMEOUT_MS
		);
		await beforeStream(app);
		await startStream(app.inspect, icecast, mount);
		await waitUntilLive(icecast, mount);
		// The stream has the password from the moment it connects, and a reconnect keeps it.
		await deletePassword(app.inspect);
		listener = await Listener.join(icecast, mount);
		return { app, probe, listener };
	} catch (err) {
		// The error to report is the one that got us here.
		await deletePassword(app.inspect).catch(() => {});
		await stopStreaming({ app, probe, listener });
		throw err;
	}
};

/** Ends a run, or what of it a failed start got to. */
export const stopStreaming = async ({
	app,
	probe,
	listener
}: Partial<StreamingRun>): Promise<void> => {
	listener?.stop();
	probe?.close();
	await app?.stop();
};

export interface Sample {
	takenAtMs: number;
	/** What the listener has heard in all. */
	bytes: number;
	/** The longest wait for a chunk since the sample before. */
	longestGapMs: number;
}

/**
 * Looks at what `listener` hears once a second for `durationMs`, and at the health of the app,
 * which `probe` reads on a connection of its own. It fails at once when Icecast hangs up on the
 * listener, which it does when the source goes, or when the app has counted lost audio.
 */
export const watchStream = async (
	listener: Listener,
	probe: DevInspect,
	durationMs: number
): Promise<Sample[]> => {
	const samples: Sample[] = [];
	const startedAtMs = Date.now();
	listener.takeLongestGapMs();
	do {
		await sleep(SAMPLE_INTERVAL_MS);
		assert.equal(listener.hasEnded, false, 'Icecast hung up on the listener');
		samples.push({
			takenAtMs: Date.now(),
			bytes: listener.bytes,
			longestGapMs: listener.takeLongestGapMs()
		});
		assertNothingWentWrong((await readStats(probe)).health);
	} while (Date.now() - startedAtMs < durationMs);
	return samples;
};

/**
 * `watchStream` while a thread is stalled. `waiting` is a call that only that thread can answer, so
 * it can't have answered before the stall is over: when it has, there was no stall. It is settled
 * before this returns, so no stall is left running for the next test.
 */
export const watchStall = async (
	listener: Listener,
	probe: DevInspect,
	stallMs: number,
	waiting: Promise<unknown>
): Promise<Sample[]> => {
	const outcome: { hasAnswered: boolean; error?: unknown } = { hasAnswered: false };
	// This promise never rejects, so a call that fails early is not an unhandled rejection. Its
	// error is thrown once the watch is over.
	const settled = waiting.then(
		() => {
			outcome.hasAnswered = true;
		},
		(error: unknown) => {
			outcome.hasAnswered = true;
			outcome.error = error;
		}
	);
	let samples: Sample[];
	try {
		samples = await watchStream(listener, probe, stallMs - STALL_MARGIN_MS);
		if (outcome.error !== undefined) throw outcome.error;
		assert.equal(outcome.hasAnswered, false, 'the thread was not stalled');
	} finally {
		await settled;
	}
	if (outcome.error !== undefined) throw outcome.error;
	return samples;
};

/** The audio of the bitrate, at the pace of time, without a gap. */
export const assertSteadyStream = (samples: Sample[]): void => {
	assert.ok(samples.length > 1, 'the watch took one sample');
	const longestGapMs = Math.max(...samples.map((sample) => sample.longestGapMs));
	assert.ok(longestGapMs < MAX_GAP_MS, `the listener waited ${Math.round(longestGapMs)} ms`);
	const [first, last] = [samples[0], samples[samples.length - 1]];
	const seconds = (last.takenAtMs - first.takenAtMs) / 1_000;
	const expectedBytes = seconds * BYTES_PER_SECOND;
	const bytes = last.bytes - first.bytes;
	assert.ok(
		Math.abs(bytes - expectedBytes) <= expectedBytes * RATE_TOLERANCE,
		`${bytes} bytes in ${seconds.toFixed(1)} s, expected about ${Math.round(expectedBytes)}`
	);
};
