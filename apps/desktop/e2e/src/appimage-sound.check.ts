import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { chmod, copyFile, mkdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { appImageToCheck, CleanUser } from './appimage.ts';
import { packModule } from './module-package.ts';
import { toneWav } from './tone-wav.ts';
import { waitUntil } from './wait.ts';
import { Session } from './webdriver.ts';

const DRIVER_PORT = 4455;
const SINK = 'check';
const RATE = 48_000;
const RECORDED_SECONDS = 3;
const TONE_HZ = 440;
const ALL_MEDIA = 'all-media';
const COMPILE_TIMEOUT_MS = 60_000;
const RECORDING_TIMEOUT_MS = 30_000;

interface SoundServer {
	/** What the log calls a device of it. */
	device: string;
	start: (user: CleanUser) => Promise<unknown>;
	/** Writes the sound of the sink to its output, as 16-bit stereo. */
	record: [string, string[]];
}

const SOUND_SERVERS: Record<string, SoundServer> = {
	pulseaudio: {
		device: 'pulseaudio:',
		start: (user) => {
			user.start('pulseaudio', [
				'-n',
				'--daemonize=no',
				'--exit-idle-time=-1',
				'--load=module-native-protocol-unix',
				`--load=module-null-sink sink_name=${SINK}`
			]);
			return waitUntil('PulseAudio', () => user.run('pactl', ['info']));
		},
		record: [
			'parec',
			[`--device=${SINK}.monitor`, '--raw', '--format=s16le', `--rate=${RATE}`, '--channels=2']
		]
	},
	pipewire: {
		device: 'pipewire:',
		start: async (user) => {
			user.start('pipewire');
			await waitUntil('PipeWire', () => user.run('pw-cli', ['info', '0']));
			user.start('wireplumber');
			await user.run('pw-cli', [
				'create-node',
				'adapter',
				`{ factory.name=support.null-audio-sink node.name=${SINK} media.class=Audio/Sink object.linger=true audio.position=[FL FR] }`
			]);
			return waitUntil('the sink to be the default', async () =>
				(await user.run('pw-metadata', ['0', 'default.audio.sink'])).includes(`"${SINK}"`)
			);
		},
		record: [
			'pw-record',
			[
				'--properties={ stream.capture.sink = true }',
				`--target=${SINK}`,
				'--format=s16',
				`--rate=${RATE}`,
				'--channels=2',
				'-'
			]
		]
	}
};

/** Runs in `linux-bundle.yml`, once for each sound server, where that is the only one. */
describe(`the AppImage with ${process.env.SOUND_SERVER}`, { timeout: 600_000 }, () => {
	const server = SOUND_SERVERS[process.env.SOUND_SERVER ?? ''];
	let user: CleanUser;
	let app: Session;
	let appImage: string;

	/** Calls a command of the app, and waits for the answer. */
	const invoke = async <T>(command: string, args: object = {}): Promise<T> => {
		await app.executeScript(
			`window.answer = undefined;
			window.__TAURI_INTERNALS__.invoke(arguments[0], arguments[1]).then(
				(value) => (window.answer = { value }),
				(error) => (window.answer = { error: JSON.stringify(error) })
			);
			return null;`,
			command,
			args
		);
		const answer = await waitUntil(
			`the answer to ${command}`,
			() => app.executeScript<{ value: T; error?: string }>('return window.answer ?? null;'),
			30_000
		);
		assert.equal(answer.error, undefined);
		return answer.value;
	};

	/** The loudness of the left channel, from 0 to 1, and how often it goes up through zero in a second. */
	const listen = async (): Promise<{ loudness: number; pitch: number }> => {
		const [program, args] = server.record;
		const recorder = spawn(program, args, {
			env: user.environment,
			stdio: ['ignore', 'pipe', 'inherit']
		});
		const frames = RECORDED_SECONDS * RATE;
		let sound = Buffer.alloc(0);
		recorder.stdout.on('data', (chunk: Buffer) => (sound = Buffer.concat([sound, chunk])));
		// One second more, because the start can be from before the recorder got its place.
		await waitUntil(
			`${program} to record`,
			async () => sound.length >= (frames + RATE) * 4,
			RECORDING_TIMEOUT_MS
		).finally(() => recorder.kill());
		const start = sound.length - frames * 4 - (sound.length % 4);
		let sum = 0;
		let rises = 0;
		let previous = 0;
		for (let frame = 0; frame < frames; frame++) {
			const sample = sound.readInt16LE(start + frame * 4) / 32_768;
			sum += sample * sample;
			if (previous < 0 && sample >= 0) rises++;
			previous = sample;
		}
		return { loudness: Math.sqrt(sum / frames), pitch: rises / RECORDED_SECONDS };
	};

	before(async () => {
		assert.ok(server, 'SOUND_SERVER has to be pulseaudio or pipewire');
		user = await CleanUser.create();
		appImage = path.join(user.home, 'Streamline.AppImage');
		await copyFile(appImageToCheck(), appImage);
		await server.start(user);
		user.environment.TAURI_WEBVIEW_AUTOMATION = 'true';
		user.start('WebKitWebDriver', [`--port=${DRIVER_PORT}`]);
		const driverUrl = `http://127.0.0.1:${DRIVER_PORT}`;
		await waitUntil('the driver', async () => (await fetch(`${driverUrl}/status`)).ok);
		app = await Session.createInWebKitGtk(driverUrl, appImage);
		await waitUntil('the page', () =>
			app.executeScript<boolean>(`return !!document.querySelector('[data-window-id]');`)
		);
	});

	after(async () => {
		await user.screenshot(`sound-${process.env.SOUND_SERVER}-last`);
		console.log(await user.log());
		await app?.close().catch(() => undefined);
		await user.remove();
	});

	it('plays a song that the user picks', async () => {
		const song = path.join(user.home, 'toon.wav');
		await writeFile(song, toneWav(60));
		await user.logSays(new RegExp(`the audio engine runs.*${server.device}`));
		assert.ok((await listen()).loudness < 0.001, 'it is silent before the song');

		const picked = invoke<string[]>('pick_files', { filters: [], multiple: false });
		await sleep(3_000);
		await user.screenshot('sound-picker');
		await user.run('xdotool', ['type', '--delay', '50', song]);
		await sleep(500);
		await user.run('xdotool', ['key', 'Return']);
		assert.deepEqual(await picked, [song]);

		const request = {
			paths: [song],
			folderId: ALL_MEDIA,
			beforeEntryId: null,
			keepSubfolders: false,
			asFolders: false,
			choices: []
		};
		await invoke('library_add', { request });
		const songId = await waitUntil('the song in the library', async () => {
			const page = await invoke<{ items: { songId: string }[] }>('library_page', {
				folderId: ALL_MEDIA,
				text: '',
				offset: 0
			});
			return page.items[0]?.songId;
		});
		const deckId = await app.executeScript<string>(
			`return [...document.querySelectorAll('[data-window-id]')]
				.find((deck) => deck.innerText.includes('Drop a song here')).dataset.windowId;`
		);
		await invoke('deck_load_song', { deckId, songId, playNow: true });
		await sleep(2_000);

		const { loudness, pitch } = await listen();

		console.log(`the sink of ${process.env.SOUND_SERVER} got`, { loudness, pitch });
		assert.ok(loudness > 0.01, `the loudness is ${loudness}`);
		assert.ok(Math.abs(pitch - TONE_HZ) < 5, `the pitch is ${pitch} Hz`);
		await user.screenshot(`sound-${process.env.SOUND_SERVER}-playing`);
	});

	it('compiles a plugin that the user opens by a relative path', async () => {
		const folder = path.join(user.home, 'mijn plugins');
		await mkdir(folder);
		await writeFile(
			path.join(folder, 'één.slplugin'),
			packModule('com.example.jingles', { 'index.js': 'export const mount = () => {};' })
		);

		await user.run(appImage, ['één.slplugin'], folder);

		const dialogSays = (text: string) =>
			waitUntil(
				`the window with "${text}"`,
				() =>
					app.executeScript<boolean>(
						`return !!document.querySelector('[role="dialog"]')?.innerText.includes(arguments[0]);`,
						text
					),
				COMPILE_TIMEOUT_MS
			);
		await dialogSays('Installing a plugin is at your own risk.');
		await sleep(1_000);
		await app.executeScript(
			`[...document.querySelectorAll('[role="dialog"] button')]
				.find((button) => button.innerText.trim() === 'Install').click();
			return null;`
		);
		await dialogSays('It works in a window of its own.');
	});

	it('opens the plugin folder without a trace of the AppImage', async () => {
		const seen = path.join(user.home, 'seen');
		const program = path.join(user.home, 'files.sh');
		await writeFile(
			program,
			`#!/bin/sh\n{ echo "folder $1"; echo "started in $(pwd)"; env; } > '${seen}.new'; mv '${seen}.new' '${seen}'\n`
		);
		await chmod(program, 0o755);
		const applications = path.join(user.dataHome, 'applications');
		await writeFile(
			path.join(applications, 'files.desktop'),
			`[Desktop Entry]\nType=Application\nName=Files\nExec=${program} %f\nMimeType=inode/directory;\n`
		);
		await user.run('xdg-mime', ['default', 'files.desktop', 'inode/directory']);

		await invoke('plugin_folder_open');

		const said = await waitUntil('the file manager', () => readFile(seen, 'utf8'));
		console.log(said);
		assert.match(said, /^folder .*\/plugins\/drop-in$/m);
		assert.match(said, new RegExp(`^started in ${user.home}$`, 'm'));
		assert.match(said, /^OF_THE_USER=yes$/m);
		assert.doesNotMatch(said, /\.mount_|appimage_extracted/);
		assert.doesNotMatch(
			said,
			/^(APPDIR|APPIMAGE|ARGV0|OWD|LD_LIBRARY_PATH|GTK_THEME|GTK_PATH|GDK_|GIO_MODULE_DIR|PIPEWIRE_|SPA_|STREAMLINE_|WEBKIT_DISABLE)=/m
		);
	});
});
