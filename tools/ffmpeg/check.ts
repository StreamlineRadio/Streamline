import { spawn, spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

const SAMPLE_RATE = 48_000;
const CHANNELS = 2;
const BYTES_PER_FRAME = CHANNELS * 4;
const AAC_FRAME = 1024;
const AAC_LC = 2;
const ADTS_SAMPLE_RATES = [
	96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
	7_350
];
const BITRATES = [64, 128, 192];

const BLOCK_MS = 10;
const LIVE_SECONDS = 4;
/** Far above what it takes, for a busy CI runner. An FFmpeg that waits for more input before it starts takes longer. */
const MAX_FIRST_BYTES_MS = 1_000;
const MIN_TIMES_REAL_TIME = 2;

/** Everything this FFmpeg may have, by the option that lists it. */
const ALLOWED = {
	encoders: ['aac'],
	decoders: ['pcm_f32le'],
	muxers: ['adts'],
	demuxers: ['f32le'],
	protocols: ['pipe']
} as const;

type Kind = keyof typeof ALLOWED;
const KINDS = Object.keys(ALLOWED) as Kind[];

/** What the program prints about itself, by option. */
export type Answers = Record<'L' | 'buildconf' | Kind, string>;

const componentNames = (kind: Kind, list: string): string[] => {
	const lines = list.split(/\r?\n/);
	const names =
		kind === 'protocols'
			? lines.filter((line) => line.startsWith('  ')).map((line) => line.trim())
			: lines
					.slice(lines.findIndex((line) => /^ -+$/.test(line)) + 1)
					.map((line) => line.trim().split(/\s+/)[1] ?? '');
	return [...new Set(names.filter((name) => name !== ''))].sort();
};

/** Why this FFmpeg can't ship with Streamline. Empty when it can. */
export const licenseProblems = (answers: Answers): string[] => {
	const problems: string[] = [];
	const license = answers.L.replace(/\s+/g, ' ');
	if (!license.includes('GNU Lesser General Public License as published'))
		problems.push('-L does not say that it is under the LGPL');
	if (!license.includes('either version 2.1 of the License, or (at your option) any later version'))
		problems.push('-L does not say version 2.1 or later');
	if (license.includes('GNU General Public License')) problems.push('-L names the GPL');
	if (license.includes('nonfree')) problems.push('-L says that it has non-free parts');

	const options: string[] = answers.buildconf.match(/--[^\s']+/g) ?? [];
	if (!options.includes('--disable-autodetect'))
		problems.push('-buildconf does not have --disable-autodetect');
	for (const option of options)
		if (/^--enable-(gpl|nonfree|version3|lib)/.test(option))
			problems.push(`-buildconf has ${option}`);

	for (const kind of KINDS) {
		const names = componentNames(kind, answers[kind]);
		const allowed: readonly string[] = ALLOWED[kind];
		for (const name of names)
			if (!allowed.includes(name)) problems.push(`-${kind} has ${name}, which it may not have`);
		for (const name of allowed)
			if (!names.includes(name)) problems.push(`-${kind} does not have ${name}`);
	}
	return problems;
};

export interface AdtsStream {
	frames: number;
	objectType: number;
	sampleRate: number;
	channels: number;
}

/** Reads the header of every frame. Throws when the bytes are anything but complete frames of one format. */
export const readAdts = (bytes: Buffer): AdtsStream => {
	const stream: AdtsStream = { frames: 0, objectType: 0, sampleRate: 0, channels: 0 };
	let offset = 0;
	while (offset < bytes.length) {
		if (offset + 7 > bytes.length) throw new Error(`a cut off header at byte ${offset}`);
		if (bytes[offset] !== 0xff || (bytes[offset + 1] & 0xf6) !== 0xf0)
			throw new Error(`no ADTS header at byte ${offset}`);
		const objectType = (bytes[offset + 2] >> 6) + 1;
		const sampleRate = ADTS_SAMPLE_RATES[(bytes[offset + 2] >> 2) & 0xf];
		const channels = ((bytes[offset + 2] & 1) << 2) | (bytes[offset + 3] >> 6);
		const length =
			((bytes[offset + 3] & 3) << 11) | (bytes[offset + 4] << 3) | (bytes[offset + 5] >> 5);
		if (length < 7 || offset + length > bytes.length)
			throw new Error(`a frame of ${length} bytes at byte ${offset} that isn't whole`);
		if (stream.frames === 0) Object.assign(stream, { objectType, sampleRate, channels });
		else if (
			objectType !== stream.objectType ||
			sampleRate !== stream.sampleRate ||
			channels !== stream.channels
		)
			throw new Error(`another format at byte ${offset}`);
		stream.frames++;
		offset += length;
	}
	return stream;
};

/** The encoder adds one frame in front, and fills up the last one. */
export const expectedFrames = (samples: number): number => Math.ceil(samples / AAC_FRAME) + 1;

/** A full FFmpeg, unlike this one, holds back the first 4 seconds or more without `-probesize 32`. */
export const encodeArguments = (kbps: number): string[] => [
	'-hide_banner',
	'-nostdin',
	...['-loglevel', 'error'],
	...['-probesize', '32'],
	...['-f', 'f32le', '-ar', String(SAMPLE_RATE), '-ac', String(CHANNELS), '-i', 'pipe:0'],
	...['-c:a', 'aac', '-b:a', `${kbps}k`],
	...['-f', 'adts', 'pipe:1']
];

/** Chords with a beat of noise, so that the encoder has as much to do as with music. */
const testMusic = (seconds: number): Buffer => {
	const samples = new Float32Array(seconds * SAMPLE_RATE * CHANNELS);
	const chords = [
		[220, 277.2, 329.6, 440],
		[196, 246.9, 293.7, 392],
		[174.6, 220, 261.6, 349.2]
	];
	let noiseState = 1;
	for (let i = 0; i < samples.length / CHANNELS; i++) {
		const time = i / SAMPLE_RATE;
		const beat = time % 0.5;
		noiseState = (noiseState * 48_271) % 0x7fffffff;
		const noise = (noiseState / 0x7fffffff - 0.5) * 0.4 * Math.exp(-beat * 25);
		const chord = chords[Math.floor(time) % chords.length];
		for (let channel = 0; channel < CHANNELS; channel++) {
			let tone = 0;
			for (const [j, frequency] of chord.entries())
				for (let harmonic = 1; harmonic <= 12; harmonic++)
					tone +=
						Math.sin(2 * Math.PI * frequency * harmonic * time + j * channel) / (harmonic * 12);
			samples[i * CHANNELS + channel] = tone * Math.exp(-(time % 1)) + noise;
		}
	}
	return Buffer.from(samples.buffer);
};

const ask = (binary: string, option: string): string => {
	const { stdout, stderr, status, error } = spawnSync(binary, ['-hide_banner', `-${option}`], {
		encoding: 'utf8'
	});
	if (error) throw error;
	if (status !== 0) throw new Error(`-${option} ended with ${status}: ${stderr}`);
	return stdout + stderr;
};

const formatProblems = (stream: AdtsStream, samples: number): string[] => {
	const problems: string[] = [];
	if (stream.objectType !== AAC_LC) problems.push(`object type ${stream.objectType}, not AAC-LC`);
	if (stream.sampleRate !== SAMPLE_RATE || stream.channels !== CHANNELS)
		problems.push(`${stream.sampleRate} Hz with ${stream.channels} channels`);
	if (stream.frames !== expectedFrames(samples))
		problems.push(`${stream.frames} frames, not ${expectedFrames(samples)}`);
	return problems;
};

/** Encodes everything at once, as fast as it goes. */
const checkEncode = (binary: string, pcm: Buffer, kbps: number): string[] => {
	const samples = pcm.length / BYTES_PER_FRAME;
	const seconds = samples / SAMPLE_RATE;
	const started = performance.now();
	const { stdout, stderr, status } = spawnSync(binary, encodeArguments(kbps), {
		input: pcm,
		maxBuffer: 1 << 30
	});
	const timesRealTime = (seconds * 1_000) / (performance.now() - started);
	if (status !== 0) return [`${kbps} kbps: ended with ${status}: ${stderr}`];

	const measuredKbps = (stdout.length * 8) / seconds / 1_000;
	console.log(
		`${kbps} kbps: ${seconds.toFixed(1)} s of sound at ${timesRealTime.toFixed(0)} times real time, ${measuredKbps.toFixed(1)} kbps with the ADTS headers`
	);
	const problems = formatProblems(readAdts(stdout), samples);
	if (Math.abs(measuredKbps / kbps - 1) > 0.1)
		problems.push(`${measuredKbps.toFixed(1)} kbps came out`);
	if (timesRealTime < MIN_TIMES_REAL_TIME)
		problems.push(`only ${timesRealTime.toFixed(1)} times real time`);
	return problems.map((problem) => `${kbps} kbps: ${problem}`);
};

/** Gives the sound at the pace of a broadcast, and looks how long it stays inside. */
const checkLive = (binary: string, pcm: Buffer): Promise<string[]> =>
	new Promise((resolve, reject) => {
		const blockBytes = (SAMPLE_RATE / 1_000) * BLOCK_MS * BYTES_PER_FRAME;
		const blocks = (LIVE_SECONDS * 1_000) / BLOCK_MS;
		const encoderProcess = spawn(binary, encodeArguments(128), {
			stdio: ['pipe', 'pipe', 'inherit']
		});
		const started = performance.now();
		const chunks: Buffer[] = [];
		let firstBytesMs = 0;
		let sentBlocks = 0;

		const pump = setInterval(() => {
			while (sentBlocks < blocks && sentBlocks * BLOCK_MS <= performance.now() - started) {
				encoderProcess.stdin.write(
					pcm.subarray(sentBlocks * blockBytes, (sentBlocks + 1) * blockBytes)
				);
				sentBlocks++;
			}
			if (sentBlocks === blocks) {
				clearInterval(pump);
				encoderProcess.stdin.end();
			}
		}, BLOCK_MS / 2);
		encoderProcess.stdout.on('data', (chunk: Buffer) => {
			if (chunks.length === 0) firstBytesMs = performance.now() - started;
			chunks.push(chunk);
		});
		encoderProcess.on('error', reject);
		encoderProcess.on('close', (exitCode) => {
			clearInterval(pump);
			if (exitCode !== 0) return resolve([`live: ended with ${exitCode}`]);
			console.log(`live: the first bytes came after ${firstBytesMs.toFixed(0)} ms`);
			const problems = formatProblems(
				readAdts(Buffer.concat(chunks)),
				(blocks * blockBytes) / BYTES_PER_FRAME
			);
			if (firstBytesMs > MAX_FIRST_BYTES_MS)
				problems.push(`the first bytes took ${firstBytesMs.toFixed(0)} ms`);
			resolve(problems.map((problem) => `live: ${problem}`));
		});
	});

const main = async (binary: string | undefined, pcmPath: string | undefined): Promise<void> => {
	if (!binary) {
		console.error('Usage: node check.ts <program> [<song as raw 32-bit float, 48 kHz, stereo>]');
		process.exit(2);
	}
	const answers = Object.fromEntries(
		(['L', 'buildconf', ...KINDS] as const).map((option) => [option, ask(binary, option)])
	) as Answers;
	const problems = licenseProblems(answers);
	if (problems.length === 0) {
		const pcm = pcmPath ? readFileSync(pcmPath) : testMusic(20);
		for (const kbps of BITRATES) problems.push(...checkEncode(binary, pcm, kbps));
		problems.push(...(await checkLive(binary, pcm)));
	}

	for (const problem of problems) console.error(`refused: ${problem}`);
	if (problems.length > 0) process.exit(1);
	console.log('This FFmpeg is LGPL 2.1 or later, and only encodes AAC-LC.');
};

if (import.meta.url === pathToFileURL(process.argv[1]).href)
	await main(process.argv[2], process.argv[3]);
