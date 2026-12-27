import assert from 'node:assert/strict';
import { MPEGDecoder } from 'mpg123-decoder';
import { SAMPLE_RATE, TONE_HZ } from './tone-wav.ts';

/** 25 ms, which is 11 whole periods of the tone. */
const WINDOW_FRAMES = 1_200;
/** A listener joins in the middle of the stream, so its first MP3 frames miss the data before them. */
const SKIPPED_SECONDS = 0.5;
/** Far above what the encoder does to the tone, and far below what one lost block does. */
const PHASE_TOLERANCE_FRAMES = 0.5;
const LEVEL_TOLERANCE = 0.05;

const PERIOD_FRAMES = SAMPLE_RATE / TONE_HZ;

interface ToneWindow {
	level: number;
	/** How far into a period of the tone the window starts, in frames. */
	phase: number;
}

const toneWindow = (samples: Float32Array): ToneWindow => {
	let inPhase = 0;
	let quadrature = 0;
	samples.forEach((sample, frame) => {
		const angle = (2 * Math.PI * frame) / PERIOD_FRAMES;
		inPhase += sample * Math.sin(angle);
		quadrature += sample * Math.cos(angle);
	});
	return {
		level: (2 * Math.hypot(inPhase, quadrature)) / samples.length,
		phase: (Math.atan2(quadrature, inPhase) / (2 * Math.PI)) * PERIOD_FRAMES
	};
};

/** How many frames the tone jumps between two phases, by the shortest way. */
const jump = (from: number, to: number): number => {
	const frames = to - from;
	return frames - Math.round(frames / PERIOD_FRAMES) * PERIOD_FRAMES;
};

export interface HeardTone {
	seconds: number;
	/** Where the tone is not the one of the 25 ms before: silence, or a jump in its phase. */
	breaks: { atSecond: number; level: number; jumpedFrames: number }[];
	/** The furthest the phase ever was from where it started. Without a break, what the encoder does. */
	largestDriftFrames: number;
}

/**
 * Looks for gaps in an MP3 of `toneWav`. A lost or a silent block of 256 frames is never a whole
 * number of periods, so the phase jumps there. Only 75 blocks in a row are, which is why the caller
 * also checks that the app counted no dropouts.
 */
export const listenForBreaks = async (mp3: Uint8Array): Promise<HeardTone> => {
	const decoder = new MPEGDecoder({ enableGapless: false });
	await decoder.ready;
	const { channelData, sampleRate, errors } = decoder.decode(mp3);
	decoder.free();
	assert.equal(sampleRate, SAMPLE_RATE);
	assert.deepEqual(errors, []);
	const samples = channelData[0].subarray(SKIPPED_SECONDS * SAMPLE_RATE);

	const windows: ToneWindow[] = [];
	for (let start = 0; start + WINDOW_FRAMES <= samples.length; start += WINDOW_FRAMES) {
		windows.push(toneWindow(samples.subarray(start, start + WINDOW_FRAMES)));
	}
	const levels = windows.map(({ level }) => level).sort((a, b) => a - b);
	const usualLevel = levels[Math.floor(levels.length / 2)];
	assert.ok(usualLevel > 0.1, `the stream has no tone: its level is ${usualLevel}`);

	const breaks: HeardTone['breaks'] = [];
	let largestDriftFrames = 0;
	windows.forEach(({ level, phase }, i) => {
		const jumpedFrames = i === 0 ? 0 : jump(windows[i - 1].phase, phase);
		if (
			Math.abs(jumpedFrames) > PHASE_TOLERANCE_FRAMES ||
			Math.abs(level / usualLevel - 1) > LEVEL_TOLERANCE
		) {
			const atSecond = SKIPPED_SECONDS + (i * WINDOW_FRAMES) / SAMPLE_RATE;
			breaks.push({ atSecond, level, jumpedFrames });
		}
		largestDriftFrames = Math.max(largestDriftFrames, Math.abs(jump(windows[0].phase, phase)));
	});
	return { seconds: samples.length / SAMPLE_RATE, breaks, largestDriftFrames };
};
