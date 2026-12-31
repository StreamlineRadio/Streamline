import { spawn, spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import {
	expectedFrames,
	KINDS,
	licenseProblems,
	readAdts,
	type AdtsStream,
	type Answers
} from './program.ts';

const SAMPLE_RATE = 48_000;
const CHANNELS = 2;
const BYTES_PER_FRAME = CHANNELS * 4;
const AAC_LC = 2;
const BITRATES = [64, 128, 192];

/** FFREPORT in the environment would make FFmpeg write a file, so it gets nothing, as in the app. */
const EMPTY_ENVIRONMENT = {};

const BLOCK_MS = 10;
const LIVE_SECONDS = 4;
/** Far above what it takes, for a busy CI runner. An FFmpeg that waits for more input before it starts takes longer. */
const MAX_FIRST_BYTES_MS = 1_000;
const MIN_TIMES_REAL_TIME = 2;

/** A full FFmpeg, unlike this one, holds back the first 4 seconds or more without `-probesize 32`. */
const encodeArguments = (kbps: number): string[] => [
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
		encoding: 'utf8',
		env: EMPTY_ENVIRONMENT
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
		env: EMPTY_ENVIRONMENT,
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
			stdio: ['pipe', 'pipe', 'inherit'],
			env: EMPTY_ENVIRONMENT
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

// Nothing imports this file, so it always runs. What the tests need is in program.ts. A condition here would let the check
// do nothing and still end with 0.
await main(process.argv[2], process.argv[3]);
