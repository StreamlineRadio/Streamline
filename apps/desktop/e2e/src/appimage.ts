import { type ChildProcess, execFile, spawn } from 'node:child_process';
import { once } from 'node:events';
import { readdirSync, readFileSync, readlinkSync } from 'node:fs';
import { mkdir, mkdtemp, readdir, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import { waitUntil } from './wait.ts';

const IDENTIFIER = 'com.streamlineradio.Streamline';
const START_TIMEOUT_MS = 60_000;
const COMMAND_TIMEOUT_MS = 30_000;

const execute = promisify(execFile);

/**
 * A user who has never started Streamline, on the desktop of the display that this runs on. The home
 * folder and the settings are new, and only the AppImages that this user runs are looked at.
 */
export class CleanUser {
	readonly home: string;
	readonly environment: NodeJS.ProcessEnv;
	readonly #started: ChildProcess[] = [];

	private constructor(home: string, runtimeFolder: string) {
		this.home = home;
		this.environment = {
			PATH: process.env.PATH,
			DISPLAY: process.env.DISPLAY,
			XAUTHORITY: process.env.XAUTHORITY,
			DBUS_SESSION_BUS_ADDRESS: process.env.DBUS_SESSION_BUS_ADDRESS,
			HOME: home,
			XDG_RUNTIME_DIR: runtimeFolder,
			XDG_CURRENT_DESKTOP: 'GNOME',
			LANG: 'C.UTF-8',
			OF_THE_USER: 'yes'
		};
	}

	static async create(): Promise<CleanUser> {
		const root = await mkdtemp(path.join(tmpdir(), 'streamline-appimage-'));
		const home = path.join(root, 'home');
		const runtimeFolder = path.join(root, 'run');
		await mkdir(path.join(home, '.config'), { recursive: true });
		await mkdir(runtimeFolder, { mode: 0o700 });
		return new CleanUser(home, runtimeFolder);
	}

	get dataHome(): string {
		return path.join(this.home, '.local/share');
	}

	get entry(): string {
		return path.join(this.dataHome, 'applications', `${IDENTIFIER}.desktop`);
	}

	/** Where the entry has the AppImage unpack when there is no FUSE. */
	get unpackFolder(): string {
		return path.join(this.home, '.cache', IDENTIFIER, 'appimage');
	}

	get plugins(): string {
		return path.join(this.dataHome, IDENTIFIER, 'plugins');
	}

	/** Runs a program to its end, and gives what it says. */
	async run(program: string, args: string[], cwd = this.home): Promise<string> {
		const { stdout } = await execute(program, args, {
			env: this.environment,
			cwd,
			timeout: COMMAND_TIMEOUT_MS
		});
		return stdout.trim();
	}

	/** Starts a program that goes on, as a double-click does. What it says goes to our own output. */
	start(program: string, args: string[] = [], cwd = this.home): ChildProcess {
		const started = spawn(program, args, {
			env: this.environment,
			cwd,
			stdio: ['ignore', 'inherit', 'inherit'],
			detached: true
		});
		started.unref();
		this.#started.push(started);
		return started;
	}

	/** Has the desktop open a file. The app that it starts keeps the output open, so `run` would wait. */
	async open(program: 'gio' | 'xdg-open', target: string): Promise<void> {
		const opener = this.start(program, program === 'gio' ? ['open', target] : [target]);
		const [exitCode] = (await once(opener, 'exit')) as [number | null];
		if (exitCode !== 0) throw new Error(`${program} ended with ${exitCode}`);
	}

	async log(): Promise<string> {
		const folder = path.join(this.dataHome, IDENTIFIER, 'logs');
		const names = await readdir(folder).catch(() => []);
		const texts = await Promise.all(names.map((name) => readFile(path.join(folder, name), 'utf8')));
		return texts.join('');
	}

	logSays(pattern: RegExp, count = 1): Promise<unknown> {
		return waitUntil(
			`${count} times ${pattern} in the log`,
			async () => [...(await this.log()).matchAll(new RegExp(pattern, 'g'))].length >= count,
			START_TIMEOUT_MS
		);
	}

	/** The app itself, without the shell and the web processes around it. */
	#processes(): number[] {
		return readdirSync('/proc')
			.filter((name) => /^\d+$/.test(name))
			.filter((name) => {
				try {
					return (
						readlinkSync(`/proc/${name}/exe`).endsWith('/usr/bin/streamline') &&
						readFileSync(`/proc/${name}/environ`, 'utf8').split('\0').includes(`HOME=${this.home}`)
					);
				} catch {
					return false;
				}
			})
			.map(Number);
	}

	/** A variable that the running app has. */
	variable(name: string): string | undefined {
		const [pid] = this.#processes();
		const variables = readFileSync(`/proc/${pid}/environ`, 'utf8').split('\0');
		return variables.find((line) => line.startsWith(`${name}=`))?.slice(name.length + 1);
	}

	/** Gives the window of the app, once it is there and the app has said so. */
	async window(): Promise<string> {
		return waitUntil(
			'the window of the app',
			async () => {
				const found = await this.run('xdotool', [
					'search',
					'--onlyvisible',
					'--name',
					'^Streamline$'
				]);
				return found.split('\n').at(-1);
			},
			START_TIMEOUT_MS
		);
	}

	async quit(): Promise<void> {
		this.#processes().forEach((pid) => process.kill(pid, 'SIGTERM'));
		await waitUntil('the app to quit', async () => this.#processes().length === 0, 20_000);
	}

	/** For who looks at the run afterwards. */
	async screenshot(name: string): Promise<void> {
		const folder = process.env.SCREENSHOTS;
		if (!folder) return;
		await mkdir(folder, { recursive: true });
		await this.run('import', ['-window', 'root', path.join(folder, `${name}.png`)]);
	}

	async remove(): Promise<void> {
		await this.quit();
		// The run of the checks ends when nothing has its output open any more.
		this.#started
			.filter((started) => started.exitCode === null && started.signalCode === null)
			.forEach((started) => started.kill());
		// The web processes end a moment after the app, and until then they write in the home folder.
		const root = path.dirname(this.home);
		await rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
	}
}

/** The file that the checks are about. */
export const appImageToCheck = (): string => {
	const file = process.env.APPIMAGE_TO_CHECK;
	if (!file) throw new Error('APPIMAGE_TO_CHECK has to be the path of the AppImage');
	return path.resolve(file);
};
