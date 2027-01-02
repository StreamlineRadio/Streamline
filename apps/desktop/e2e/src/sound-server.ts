import { execFile, spawn, type ChildProcess } from 'node:child_process';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import { killGroup, liveLeaders } from './process-groups.ts';
import { waitUntil } from './wait.ts';

const run = promisify(execFile);

const COMMAND_TIMEOUT_MS = 5_000;
/** The name of the output in PipeWire. The app's id of it ends in this. */
export const OUTPUT_NAME = 'streamline-e2e-output';

/** The programs of the packages `pipewire` and `wireplumber`. */
const PROGRAMS = ['pipewire', 'wireplumber', 'pw-cli', 'pw-metadata'];

/** What has the same group goes by the same clock. */
const MICROPHONES_GROUP = 'streamline-e2e-microphones';

/**
 * PipeWire without a module or a library that knows sound cards. The microphones go by the clock that
 * is the only object here. A tone that goes by its own clock stands still for good ("out of buffers")
 * the first time that a busy machine is late for it.
 */
const PIPEWIRE_CONFIG = `
context.properties = { core.daemon = true core.name = pipewire-0 }
context.spa-libs = {
	audio.convert.* = audioconvert/libspa-audioconvert
	audio.adapt = audioconvert/libspa-audioconvert
	support.* = support/libspa-support
	audiotestsrc = audiotestsrc/libspa-audiotestsrc
}
context.modules = [
	{ name = libpipewire-module-protocol-native }
	{ name = libpipewire-module-metadata }
	{ name = libpipewire-module-spa-node-factory }
	{ name = libpipewire-module-client-node }
	{ name = libpipewire-module-access }
	{ name = libpipewire-module-adapter }
	{ name = libpipewire-module-link-factory }
]
context.objects = [
	{
		factory = spa-node-factory
		args = {
			factory.name = support.node.driver
			node.name = streamline-e2e-clock
			node.group = ${MICROPHONES_GROUP}
			priority.driver = 30000
		}
	}
]
`;

/** A sink that takes sound at the pace of a sound card and throws it away. */
const outputProperties = (name: string, description: string) => `{
	factory.name = support.null-audio-sink
	node.name = ${name}
	node.description = "${description}"
	media.class = Audio/Sink
	audio.position = [ FL FR ]
	object.linger = true
}`;

/** A microphone with one channel, that hears a tone. */
const microphoneProperties = (name: string) => `{
	factory.name = audiotestsrc
	node.name = ${name}
	node.description = "${name}"
	node.group = ${MICROPHONES_GROUP}
	media.class = Audio/Source
	audio.channels = 1
	audio.position = [ MONO ]
	object.linger = true
}`;

/**
 * Whether this machine has what a `SoundServer` needs. With `STREAMLINE_TEST_SERVERS=required`,
 * which CI sets, it throws when it doesn't: the tests that play must not pass by skipping there.
 */
export const canRunSoundServer = async (): Promise<boolean> => {
	try {
		for (const program of PROGRAMS) await run(program, ['--version']);
		return true;
	} catch (err) {
		const message = 'a test that plays sound needs the packages pipewire and wireplumber';
		if (process.env.STREAMLINE_TEST_SERVERS === 'required') {
			throw new Error(`${message} (STREAMLINE_TEST_SERVERS=required)`, { cause: err });
		}
		console.warn(`skipping: ${message}`);
		return false;
	}
};

/**
 * A PipeWire of the test's own, with an output that nobody hears, which the test can plug in and
 * out like the other devices it adds. It never touches the sound of the machine: it has a folder of its own for its socket, its
 * settings and its state, it loads nothing that finds sound cards, and while it runs an app that
 * gets `appEnvironment` finds this server first and no sound card.
 */
export class SoundServer {
	readonly #dir: string;
	readonly #processes: ChildProcess[] = [];

	private constructor(dir: string) {
		this.#dir = dir;
	}

	/** Starts the server with its output plugged in, as the default output. */
	static async start(): Promise<SoundServer> {
		const server = new SoundServer(await mkdtemp(path.join(tmpdir(), 'streamline-sound-')));
		try {
			const configPath = path.join(server.#dir, 'pipewire.conf');
			await mkdir(server.#runtimeDir, { mode: 0o700 });
			await writeFile(configPath, PIPEWIRE_CONFIG);
			await writeFile(server.#emptyAlsaConfig, '');
			server.#spawn('pipewire', ['--config', configPath]);
			await waitUntil('PipeWire', () => server.#command('pw-cli', ['info', '0']));
			// The profile without hardware: it links the app to the output and picks the default.
			server.#spawn('wireplumber', ['--profile', 'policy']);
			await server.plugIn();
			return server;
		} catch (err) {
			await server.stop();
			throw err;
		}
	}

	/** For the app, so that it plays on this server. */
	get appEnvironment(): Record<string, string> {
		return {
			STREAMLINE_AUDIO_BACKEND: 'device',
			PIPEWIRE_RUNTIME_DIR: this.#runtimeDir,
			PIPEWIRE_REMOTE: 'pipewire-0',
			PULSE_SERVER: `unix:${path.join(this.#runtimeDir, 'no-pulse')}`,
			ALSA_CONFIG_PATH: this.#emptyAlsaConfig
		};
	}

	/** Adds the output, and waits until it is the default one. */
	async plugIn(): Promise<void> {
		await this.addOutput(OUTPUT_NAME);
		await waitUntil('the default output', async () =>
			(await this.#command('pw-metadata', ['0', 'default.audio.sink'])).includes(OUTPUT_NAME)
		);
	}

	/** Takes the output away. */
	async unplug(): Promise<void> {
		await this.remove(OUTPUT_NAME);
	}

	/** The app shows the description as the name of the device. */
	async addOutput(name: string, description = name): Promise<void> {
		const properties = outputProperties(name, description);
		await this.#command('pw-cli', ['create-node', 'adapter', properties]);
	}

	async addMicrophone(name: string): Promise<void> {
		await this.#command('pw-cli', ['create-node', 'adapter', microphoneProperties(name)]);
	}

	/** Takes a device away. As with a real one, PipeWire tells the app that has it open nothing. */
	async remove(name: string): Promise<void> {
		await this.#command('pw-cli', ['destroy', name]);
	}

	async stop(): Promise<void> {
		for (const child of this.#processes) {
			const hasEnded = child.exitCode !== null || child.signalCode !== null;
			const ended = hasEnded || new Promise((resolve) => child.once('exit', resolve));
			killGroup(child);
			await ended;
			liveLeaders.delete(child);
		}
		await rm(this.#dir, { recursive: true, force: true, maxRetries: 5 });
	}

	get #runtimeDir(): string {
		return path.join(this.#dir, 'run');
	}

	get #emptyAlsaConfig(): string {
		return path.join(this.#dir, 'alsa.conf');
	}

	get #environment(): NodeJS.ProcessEnv {
		return {
			...process.env,
			...this.appEnvironment,
			XDG_RUNTIME_DIR: this.#runtimeDir,
			XDG_CONFIG_HOME: path.join(this.#dir, 'config'),
			XDG_STATE_HOME: path.join(this.#dir, 'state'),
			DBUS_SESSION_BUS_ADDRESS: `unix:path=${path.join(this.#runtimeDir, 'no-bus')}`
		};
	}

	#spawn(program: string, args: string[]): void {
		const child = spawn(program, args, {
			env: this.#environment,
			stdio: 'ignore',
			detached: true
		});
		liveLeaders.add(child);
		this.#processes.push(child);
	}

	async #command(program: string, args: string[]): Promise<string> {
		const { stdout } = await run(program, args, {
			env: this.#environment,
			timeout: COMMAND_TIMEOUT_MS
		});
		return stdout;
	}
}
