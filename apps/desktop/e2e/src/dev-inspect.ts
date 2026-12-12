import { readFile } from 'node:fs/promises';
import { createConnection, type Socket } from 'node:net';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { waitUntil } from './wait.ts';

const DISCOVERY_FILE = 'dev-inspect.json';

interface Answer {
	id: number;
	result?: unknown;
	error?: string;
}

interface Pending {
	method: string;
	resolve: (result: never) => void;
	reject: (reason: Error) => void;
}

/** The client of the dev-inspect bridge of a debug build. Its methods are in `crates/dev-inspect`. */
export class DevInspect {
	readonly #socket: Socket;
	readonly #token: string;
	readonly #pending = new Map<number, Pending>();
	#nextId = 1;

	private constructor(socket: Socket, token: string) {
		this.#socket = socket;
		this.#token = token;
		createInterface({ input: socket }).on('line', (line) => this.#answer(JSON.parse(line)));
		socket.on('close', () => this.#failPending(new Error('dev-inspect closed the connection')));
		socket.on('error', (err) => this.#failPending(err));
	}

	/** Connects to the bridge of the app whose data folder is `dataDir`, once the app has written its port. */
	static async connect(dataDir: string): Promise<DevInspect> {
		const { port, token } = await waitUntil(
			DISCOVERY_FILE,
			async () => JSON.parse(await readFile(path.join(dataDir, DISCOVERY_FILE), 'utf8')),
			30_000
		);
		const socket = createConnection({ host: '127.0.0.1', port });
		await new Promise((resolve, reject) => socket.once('connect', resolve).once('error', reject));
		return new DevInspect(socket, token);
	}

	call<T = unknown>(method: string, params: object = {}): Promise<T> {
		const id = this.#nextId++;
		return new Promise<T>((resolve, reject) => {
			this.#pending.set(id, { method, resolve, reject });
			this.#socket.write(`${JSON.stringify({ token: this.#token, id, method, params })}\n`);
		});
	}

	close(): void {
		this.#socket.destroy();
	}

	#answer({ id, result, error }: Answer): void {
		const pending = this.#pending.get(id);
		if (!pending) return;
		this.#pending.delete(id);
		if (error === undefined) pending.resolve(result as never);
		else pending.reject(new Error(`dev-inspect ${pending.method}: ${error}`));
	}

	#failPending(reason: Error): void {
		for (const pending of this.#pending.values()) pending.reject(reason);
		this.#pending.clear();
	}
}
