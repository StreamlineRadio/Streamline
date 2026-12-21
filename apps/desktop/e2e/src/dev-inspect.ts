import { readFile } from 'node:fs/promises';
import { createConnection, type Socket } from 'node:net';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { waitUntil } from './wait.ts';

export const DISCOVERY_FILE = 'dev-inspect.json';

interface Pending {
	method: string;
	resolve: (result: unknown) => void;
	reject: (reason: Error) => void;
}

export const isRecord = (value: unknown): value is Record<string, unknown> =>
	typeof value === 'object' && value !== null;

const readDiscovery = async (dataDir: string): Promise<{ port: number; token: string }> => {
	const discovery: unknown = JSON.parse(await readFile(path.join(dataDir, DISCOVERY_FILE), 'utf8'));
	if (
		!isRecord(discovery) ||
		typeof discovery.port !== 'number' ||
		typeof discovery.token !== 'string'
	) {
		throw new Error(`${DISCOVERY_FILE} has no port and token`);
	}
	return { port: discovery.port, token: discovery.token };
};

/** The client of the dev-inspect bridge of a debug build. Its methods are in `crates/dev-inspect`. */
export class DevInspect {
	readonly #socket: Socket;
	readonly #token: string;
	readonly #pending = new Map<number, Pending>();
	#nextId = 1;

	private constructor(socket: Socket, token: string) {
		this.#socket = socket;
		this.#token = token;
		createInterface({ input: socket }).on('line', (line) => this.#answer(line));
		socket.on('close', () => this.#failPending(new Error('dev-inspect closed the connection')));
		socket.on('error', (err) => this.#failPending(err));
	}

	/** Connects to the bridge of the app whose data folder is `dataDir`, once the app has written its port. */
	static async connect(dataDir: string): Promise<DevInspect> {
		const { port, token } = await waitUntil(DISCOVERY_FILE, () => readDiscovery(dataDir), 30_000);
		const socket = createConnection({ host: '127.0.0.1', port });
		await new Promise((resolve, reject) => socket.once('connect', resolve).once('error', reject));
		return new DevInspect(socket, token);
	}

	call<T = unknown>(method: string, params: object = {}): Promise<T> {
		const id = this.#nextId++;
		return new Promise<T>((resolve, reject) => {
			this.#pending.set(id, { method, resolve: (result) => resolve(result as T), reject });
			this.#socket.write(`${JSON.stringify({ token: this.#token, id, method, params })}\n`);
		});
	}

	close(): void {
		this.#socket.destroy();
	}

	#answer(line: string): void {
		let answer: unknown;
		try {
			answer = JSON.parse(line);
		} catch {
			this.#failPending(new Error(`dev-inspect answered with something that is not JSON: ${line}`));
			return;
		}
		if (!isRecord(answer) || typeof answer.id !== 'number') {
			this.#failPending(new Error(`dev-inspect answered without an id: ${line}`));
			return;
		}
		const pending = this.#pending.get(answer.id);
		if (!pending) return;
		this.#pending.delete(answer.id);
		if (answer.error === undefined) pending.resolve(answer.result);
		else pending.reject(new Error(`dev-inspect ${pending.method}: ${answer.error}`));
	}

	#failPending(reason: Error): void {
		for (const pending of this.#pending.values()) pending.reject(reason);
		this.#pending.clear();
	}
}
