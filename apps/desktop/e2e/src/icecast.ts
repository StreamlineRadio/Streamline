import { readFile } from 'node:fs/promises';
import { createConnection } from 'node:net';
import path from 'node:path';
import { describe } from 'node:test';

const ENV_FILE = path.resolve(import.meta.dirname, '../../../../dev/.test-servers.env');
const HOST = '127.0.0.1';
const CONNECT_TIMEOUT_MS = 1_000;
/** The default admin account of the test server. The password is a dummy. */
const ADMIN_CREDENTIALS = 'admin:hackme';

export interface Icecast {
	host: string;
	port: number;
	sourcePassword: string;
}

const portAcceptsConnections = (port: number): Promise<boolean> =>
	new Promise((resolve) => {
		const socket = createConnection({ host: HOST, port, timeout: CONNECT_TIMEOUT_MS });
		const finish = (isUp: boolean) => {
			socket.destroy();
			resolve(isUp);
		};
		socket.once('connect', () => finish(true));
		socket.once('timeout', () => finish(false));
		socket.once('error', () => finish(false));
	});

const envValue = (envFile: string, key: string): string | undefined =>
	envFile
		.split('\n')
		.map((line) => line.trim())
		.find((line) => line.startsWith(`${key}=`))
		?.slice(key.length + 1);

/**
 * The Icecast test server that `pnpm test-servers:up` starts, or undefined when it is down. With
 * `STREAMLINE_TEST_SERVERS=required`, which CI sets, it throws instead: a streaming test must not
 * pass by skipping.
 */
const findIcecast = async (): Promise<Icecast | undefined> => {
	const envFile = await readFile(ENV_FILE, 'utf8').catch(() => undefined);
	const port = Number(envFile && envValue(envFile, 'ICECAST_PORT'));
	const sourcePassword = envFile && envValue(envFile, 'ICECAST_SOURCE_PASSWORD');
	if (port && sourcePassword && (await portAcceptsConnections(port)))
		return { host: HOST, port, sourcePassword };
	const message = 'the Icecast test server is not up; start it with `pnpm test-servers:up`';
	if (process.env.STREAMLINE_TEST_SERVERS === 'required') {
		throw new Error(`${message} (STREAMLINE_TEST_SERVERS=required)`);
	}
	console.warn(`skipping: ${message}`);
	return undefined;
};

/** A suite that needs the Icecast test server: skipped while the server is down, and failed in CI. */
export const describeWithIcecast = async (
	name: string,
	suite: (icecast: Icecast) => void
): Promise<void> => {
	const icecast = await findIcecast();
	describe(name, { skip: icecast === undefined }, () => {
		if (icecast) suite(icecast);
	});
};

/** What the server says of a mount, as XML. */
const mountStats = async (icecast: Icecast, mount: string): Promise<string> => {
	const response = await fetch(`http://${icecast.host}:${icecast.port}/admin/stats.xml`, {
		headers: { authorization: `Basic ${Buffer.from(ADMIN_CREDENTIALS).toString('base64')}` },
		signal: AbortSignal.timeout(5_000)
	});
	if (!response.ok) throw new Error(`Icecast answered ${response.status} to its admin stats`);
	const [, fromMount = ''] = (await response.text()).split(`<source mount="${mount}">`);
	return fromMount.split('</source>')[0];
};

/**
 * Whether `mount` has a source that streams. The stats also list a mount for a while after the
 * server refused its source, such as when it is full, but then without a start.
 */
export const mountIsLive = async (icecast: Icecast, mount: string): Promise<boolean> =>
	(await mountStats(icecast, mount)).includes('<stream_start>');

/** The title that the server shows for a mount, or undefined when it has none. */
export const shownTitle = async (icecast: Icecast, mount: string): Promise<string | undefined> =>
	/<title>(.*?)<\/title>/.exec(await mountStats(icecast, mount))?.[1];

/** Makes the server drop the source of `mount`, as when the connection is lost. */
export const killSource = async (icecast: Icecast, mount: string): Promise<void> => {
	const response = await fetch(
		`http://${icecast.host}:${icecast.port}/admin/killsource?mount=${encodeURIComponent(mount)}`,
		{
			headers: { authorization: `Basic ${Buffer.from(ADMIN_CREDENTIALS).toString('base64')}` },
			signal: AbortSignal.timeout(5_000)
		}
	);
	if (!response.ok) throw new Error(`Icecast answered ${response.status} to killing ${mount}`);
};

/** Listens to a mount and keeps what comes in. Icecast ends the listening when the source goes. */
export class Listener {
	readonly #abort = new AbortController();
	readonly #chunks: Uint8Array[] = [];
	#bytes = 0;
	#hasEnded = false;
	#lastChunkAtMs = performance.now();
	#longestGapMs = 0;

	static async join(icecast: Icecast, mount: string): Promise<Listener> {
		const listener = new Listener();
		const response = await fetch(`http://${icecast.host}:${icecast.port}${mount}`, {
			signal: listener.#abort.signal
		});
		if (!response.ok || !response.body) {
			throw new Error(`Icecast answered ${response.status} to a listener of ${mount}`);
		}
		void listener.#read(response.body);
		return listener;
	}

	get bytes(): number {
		return this.#bytes;
	}

	/** All it has heard since it joined. */
	get heard(): Uint8Array {
		return Buffer.concat(this.#chunks);
	}

	/** Whether Icecast has hung up on this listener. */
	get hasEnded(): boolean {
		return this.#hasEnded;
	}

	/** The longest wait between two chunks since the last call. A wait still going on counts. */
	takeLongestGapMs(): number {
		const longest = Math.max(this.#longestGapMs, performance.now() - this.#lastChunkAtMs);
		this.#longestGapMs = 0;
		return longest;
	}

	stop(): void {
		this.#abort.abort();
	}

	async #read(body: ReadableStream<Uint8Array>): Promise<void> {
		try {
			for await (const chunk of body) {
				const now = performance.now();
				this.#longestGapMs = Math.max(this.#longestGapMs, now - this.#lastChunkAtMs);
				this.#lastChunkAtMs = now;
				this.#bytes += chunk.byteLength;
				this.#chunks.push(chunk);
			}
		} catch {
			// Icecast may reset the connection instead of closing it, which ends the listening too.
		}
		this.#hasEnded = !this.#abort.signal.aborted;
	}
}
