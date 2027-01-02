import assert from 'node:assert/strict';
import { MPEGDecoder } from 'mpg123-decoder';
import { SAMPLE_RATE, TONE_HZ } from './tone-wav.ts';

/** What the engine renders at once, and so what it can lose or send as silence. */
export const BLOCK_FRAMES = 256;
const PERIOD_FRAMES = SAMPLE_RATE / TONE_HZ;
/** 31 ms, which is 16 whole periods of the tone. */
const WINDOW_FRAMES = 1_500;
/** Ten frames of a 128 kbps MP3. The first ones after a cut miss the data before them. */
const LEAD_IN_BYTES = 3_840;
const LEAD_IN_SAMPLES = 11_520;

/** One lost block shifts the tone by 25 frames. The encoder shifts it by a few hundredths. */
const JUMP_TOLERANCE_FRAMES = 0.5;
/** No number of lost blocks below 375 shifts the tone by less than a quarter of a frame. */
const SHIFT_TOLERANCE_FRAMES = 0.1;
/** An MP3 shifts the tone by up to 0.21 frames right after a silence that itself wasn't heard. */
const SHIFT_TOLERANCE_NEAR_SILENCE_FRAMES = 0.24;
/** 8 ms, which is 4 whole periods of the tone, for the short tone before or after a late block. */
const SHORT_WINDOW_FRAMES = 375;
/**
 * An MP3 shifts such a window next to a silence by up to a third of a frame, and what is left of a
 * silence at its start adds half a frame. Up to 25 lost blocks shift the tone by 3.5 frames or more.
 */
const SHIFT_TOLERANCE_IN_SHORT_WINDOW_FRAMES = 2;
const LEVEL_TOLERANCE = 0.05;
/** The tone itself is below this share of its level for a twelfth of a period. */
const QUIET_LEVEL = 0.25;
/** Twice as long as the tone itself is that quiet. */
const MIN_SILENCE_FRAMES = 16;
/** A granule of an MP3. A silence changes the tone up to this far from it. */
const SMEAR_FRAMES = 576;
/** What an MP3 leaves of a silence is far below this share of the tone. */
const SILENT_LEVEL = 0.001;
/** The silence of a late block can lie across two windows, and the tone has jumped in the next one. */
export const BREAKS_PER_LATE_BLOCK = 3;
/**
 * 80 ms. A silent device is lost after 100 ms (ADR 0003), so a timer that makes up for that time
 * puts some 17 silent blocks in a row on air. A thread without real-time priority is rarely this late.
 */
const MAX_LATE_BLOCKS_IN_A_ROW = 15;

/** The part of an MP3 between two of its bytes, decoded. The first of them is past `LEAD_IN_BYTES`. */
export const decodePart = async (mp3: Uint8Array, from: number, to: number) => {
	assert.ok(from >= LEAD_IN_BYTES, `${from} bytes is too early in the stream`);
	const decoder = new MPEGDecoder({ enableGapless: false });
	await decoder.ready;
	const decoded = decoder.decode(mp3.subarray(from - LEAD_IN_BYTES, to));
	decoder.free();
	assert.equal(decoded.sampleRate, SAMPLE_RATE);
	assert.deepEqual(decoded.errors, []);
	return decoded.channelData[0].subarray(LEAD_IN_SAMPLES);
};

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

/** The shortest way from one place in a period to another, in frames. */
const shift = (from: number, to: number): number => {
	const frames = to - from;
	return frames - Math.round(frames / PERIOD_FRAMES) * PERIOD_FRAMES;
};

/** Late blocks in a row. */
interface Silence {
	start: number;
	end: number;
	blocks: number;
}

const silencesIn = (samples: Float32Array, quietLevel: number): Silence[] => {
	const silences: Silence[] = [];
	let start = 0;
	for (let end = 0; end <= samples.length; end++) {
		if (end < samples.length && Math.abs(samples[end]) < quietLevel) continue;
		// Of a silence that goes on before or after the samples, only a part is in them.
		const goesOn = start === 0 || end === samples.length;
		const isSilence = goesOn && end - start >= MIN_SILENCE_FRAMES;
		const blocks = Math.max(isSilence ? 1 : 0, Math.round((end - start) / BLOCK_FRAMES));
		if (blocks > 0) silences.push({ start, end, blocks });
		start = end + 1;
	}
	return silences;
};

/**
 * How far the tone shifted, apart from what the silences in it explain. It is measured from the first
 * window without a silence to the last one, which also stay `smearFrames` away from the silences.
 */
const unexplainedShift = (
	samples: Float32Array,
	silences: Silence[],
	windowFrames: number,
	smearFrames: number
): number => {
	let [from, to] = [0, samples.length];
	for (const { start, end } of silences) {
		if (start < from + windowFrames + smearFrames) from = end + smearFrames;
	}
	for (const { start, end } of silences.toReversed()) {
		if (end > to - windowFrames - smearFrames) to = start - smearFrames;
	}
	const last = to - windowFrames;
	assert.ok(from < last, 'there is too little tone between the silences');
	const [first, second] = [from, last].map(
		(start) => toneWindow(samples.subarray(start, start + windowFrames)).phase
	);
	const silentFrames = silences
		.filter(({ start }) => start > from && start < last)
		.reduce((frames, { blocks }) => frames + blocks * BLOCK_FRAMES, 0);
	return shift(first + last - from - silentFrames, second);
};

export interface HeardTone {
	seconds: number;
	/** Where the tone is not the one of the window before: silence, or a jump in its phase. */
	breaks: { atSecond: number; level: number; jumpedFrames: number }[];
	/** Blocks of silence, after which the tone goes on where it was. */
	silentBlocks: number;
	/** What those don't explain of how far the tone shifted: 25.25 frames for each lost block. */
	unexplainedFrames: number;
	/** The same with the short tone before the first and after the last silence, and less exact. */
	unexplainedFramesToTheEnds: number;
	longestSilenceFrames: number;
}

const toneWindows = (samples: Float32Array): ToneWindow[] => {
	const windows: ToneWindow[] = [];
	for (let start = 0; start + WINDOW_FRAMES <= samples.length; start += WINDOW_FRAMES) {
		windows.push(toneWindow(samples.subarray(start, start + WINDOW_FRAMES)));
	}
	return windows;
};

/** What is left of the tone of `toneWav` in samples of it. */
export const measureTone = (samples: Float32Array): HeardTone => {
	const windows = toneWindows(samples);
	const levels = windows.map(({ level }) => level).sort((a, b) => a - b);
	const usualLevel = levels[Math.floor(levels.length / 2)];
	assert.ok(usualLevel > 0.1, `there is no tone: its level is ${usualLevel}`);

	const breaks = windows.flatMap(({ level, phase }, i) => {
		const jumpedFrames = i === 0 ? 0 : shift(windows[i - 1].phase, phase);
		const isWhole =
			Math.abs(jumpedFrames) <= JUMP_TOLERANCE_FRAMES &&
			Math.abs(level / usualLevel - 1) <= LEVEL_TOLERANCE;
		return isWhole ? [] : [{ atSecond: (i * WINDOW_FRAMES) / SAMPLE_RATE, level, jumpedFrames }];
	});
	const silences = silencesIn(samples, usualLevel * QUIET_LEVEL);
	return {
		seconds: samples.length / SAMPLE_RATE,
		breaks,
		silentBlocks: silences.reduce((total, { blocks }) => total + blocks, 0),
		unexplainedFrames: unexplainedShift(samples, silences, WINDOW_FRAMES, SMEAR_FRAMES),
		unexplainedFramesToTheEnds: unexplainedShift(samples, silences, SHORT_WINDOW_FRAMES, 0),
		longestSilenceFrames: Math.max(0, ...silences.map(({ start, end }) => end - start))
	};
};

export interface HeardFade {
	/** From the last of the whole tone to the first of the silence. */
	seconds: number;
	/** The windows where the tone jumps, gets louder, or falls faster than a fade over a second does. */
	breaks: { atSecond: number; level: number; before: number; jumpedFrames: number }[];
	/** The level at the end, as a share of the one at the start. */
	remainder: number;
}

/** The fade-out in samples that start in the whole tone of `toneWav` and end in silence. */
export const measureFade = (samples: Float32Array): HeardFade => {
	const windows = toneWindows(samples);
	// Not that of the first window, which can have a late block in it.
	const fullLevel = Math.max(...windows.map(({ level }) => level));
	assert.ok(fullLevel > 0.1, `there is no tone: its level is ${fullLevel}`);
	const shares = windows.map(({ level }) => level / fullLevel);
	const windowSeconds = WINDOW_FRAMES / SAMPLE_RATE;
	const breaks = windows.slice(1).flatMap(({ phase }, i) => {
		const [before, level] = [shares[i], shares[i + 1]];
		// Of a tone that is nearly gone there is no phase to speak of.
		const jumpedFrames = level < QUIET_LEVEL ? 0 : shift(windows[i].phase, phase);
		const isSmooth =
			Math.abs(jumpedFrames) <= JUMP_TOLERANCE_FRAMES &&
			level - before <= LEVEL_TOLERANCE &&
			before - level <= 2 * windowSeconds + LEVEL_TOLERANCE;
		return isSmooth ? [] : [{ atSecond: (i + 1) * windowSeconds, level, before, jumpedFrames }];
	});
	const start = shares.findLastIndex((share) => share > 1 - LEVEL_TOLERANCE);
	const end = shares.findLastIndex((share) => share >= SILENT_LEVEL) + 1;
	return { seconds: (end - start) * windowSeconds, breaks, remainder: shares[shares.length - 1] };
};

/**
 * Fails when the tone misses more than the blocks the app counted as late in it. Each of those is a
 * block of silence, after which the tone goes on where it was, so the silences in it explain all of
 * its shift. A block that was lost shifts it further. When the count is of a longer time than the
 * tone was heard, some of the `lateBlocks` may not be in it, but `atLeast` of them are.
 */
export const assertOnlyLateBlocks = (
	heardTone: HeardTone,
	lateBlocks: number,
	atLeast = lateBlocks
): void => {
	const { breaks, silentBlocks, longestSilenceFrames } = heardTone;
	const report = JSON.stringify({ ...heardTone, lateBlocks });
	assert.ok(silentBlocks <= lateBlocks, `more silent blocks than late ones: ${report}`);
	assert.ok(silentBlocks >= atLeast, `fewer silent blocks than late ones: ${report}`);
	assert.ok(breaks.length <= silentBlocks * BREAKS_PER_LATE_BLOCK, `breaks: ${report}`);
	const toleranceFrames =
		silentBlocks < lateBlocks ? SHIFT_TOLERANCE_NEAR_SILENCE_FRAMES : SHIFT_TOLERANCE_FRAMES;
	for (const [frames, tolerance] of [
		[heardTone.unexplainedFrames, toleranceFrames],
		[heardTone.unexplainedFramesToTheEnds, SHIFT_TOLERANCE_IN_SHORT_WINDOW_FRAMES]
	]) {
		assert.ok(
			Math.abs(frames) <= tolerance,
			`shifted by ${frames} frames that no late block explains: ${report}`
		);
	}
	assert.ok(
		longestSilenceFrames <= MAX_LATE_BLOCKS_IN_A_ROW * BLOCK_FRAMES,
		`silent for too long: ${report}`
	);
};
