import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { assertOnlyLateBlocks, BLOCK_FRAMES, measureFade, measureTone } from './tone-breaks.ts';
import { SAMPLE_RATE, TONE_HZ } from './tone-wav.ts';

const LEVEL = 0.5;
const TONE_BLOCKS = 40;

/** A stream of the engine, block by block. */
class Stream {
	readonly #samples: number[] = [];
	#toneFrame = 0;

	/** The next blocks of the tone. */
	tone(blocks = TONE_BLOCKS): this {
		for (let i = 0; i < blocks * BLOCK_FRAMES; i++) {
			const angle = (2 * Math.PI * TONE_HZ * this.#toneFrame++) / SAMPLE_RATE;
			this.#samples.push(LEVEL * Math.sin(angle));
		}
		return this;
	}

	/** Late blocks: silence, and the tone waits. */
	silence(blocks: number): this {
		for (let i = 0; i < blocks * BLOCK_FRAMES; i++) this.#samples.push(0);
		return this;
	}

	/** Blocks that were rendered, but never reached the stream. */
	lose(blocks: number): this {
		this.#toneFrame += blocks * BLOCK_FRAMES;
		return this;
	}

	/** The tone goes down to silence over a second. */
	fade(): this {
		const start = this.#samples.length;
		this.tone(Math.ceil(SAMPLE_RATE / BLOCK_FRAMES));
		for (let frame = start; frame < this.#samples.length; frame++) {
			this.#samples[frame] *= Math.max(0, 1 - (frame - start) / SAMPLE_RATE) ** 2;
		}
		return this;
	}

	/** What a listener gets of it that comes and goes this many frames too late and too early. */
	heard(missedFrames = 0, cutFrames = 0): Float32Array {
		return Float32Array.from(this.#samples.slice(missedFrames, this.#samples.length - cutFrames));
	}

	check(lateBlocks: number, atLeast?: number): void {
		assertOnlyLateBlocks(measureTone(this.heard()), lateBlocks, atLeast);
	}
}

describe('the check for breaks in the tone', () => {
	const withTenLateBlocks = () => new Stream().tone().silence(1).tone().silence(9).tone();

	it('passes a whole tone, and late blocks that were counted', () => {
		new Stream().tone().check(0);
		withTenLateBlocks().check(10);
	});

	it('fails on late blocks when the count is not theirs', () => {
		for (const lateBlocks of [0, 9, 11]) {
			assert.throws(() => withTenLateBlocks().check(lateBlocks), /silent blocks than late ones/);
		}
	});

	it('fails on any number of lost blocks up to 2 s, on top of late ones that were counted', () => {
		for (let lost = 1; lost < 375; lost++) {
			assert.throws(
				() => withTenLateBlocks().lose(lost).tone().check(10),
				/no late block explains/,
				`${lost} lost blocks passed`
			);
		}
	});

	it('fails on a lost block next to a silent one, which shift the tone back', () => {
		const stream = () => new Stream().tone().lose(1).silence(1).tone();
		assert.throws(() => stream().check(0), /more silent blocks/);
		assert.throws(() => stream().check(1), /no late block explains/);
	});

	it('passes when more blocks were late than the ones that are heard, but no fewer', () => {
		// As in CI: 7 blocks were late, and 2 of them after the listener came.
		const twoOfThem = () => new Stream().tone().silence(1).tone(14).silence(1).tone();
		twoOfThem().check(7, 0);
		twoOfThem().check(2, 0);
		assert.throws(() => twoOfThem().check(1, 0), /more silent blocks/);
		assert.throws(() => twoOfThem().check(7), /fewer silent blocks/);
	});

	it('still fails on any number of lost blocks up to 2 s then', () => {
		for (let lost = 1; lost < 375; lost++) {
			assert.throws(
				() => withTenLateBlocks().lose(lost).tone().check(99, 0),
				/no late block explains/,
				`${lost} lost blocks passed`
			);
		}
	});

	it('passes a late block that is anywhere around where the listener comes and goes', () => {
		const stream = new Stream().tone(20).silence(1).tone(2).silence(2).tone().silence(1).tone(20);
		for (let frames = 0; frames < 40 * BLOCK_FRAMES; frames += 41) {
			for (const heard of [stream.heard(frames), stream.heard(0, frames)]) {
				assertOnlyLateBlocks(measureTone(heard), 4, 0);
			}
		}
	});

	it('fails on a lost block anywhere in a whole tone', () => {
		for (let before = 1; before < TONE_BLOCKS; before++) {
			const stream = new Stream().tone(before).lose(1);
			assert.throws(
				() => stream.tone(TONE_BLOCKS - before).check(0),
				/: (breaks|shifted by)/,
				`a lost block after ${before} blocks passed`
			);
		}
	});

	it('fails on a lost block close to a late one, also right after the start or right before the end', () => {
		new Stream().tone(6).silence(1).tone().silence(1).tone(6).check(2);
		for (let first = 1; first < 8; first++) {
			for (let second = 0; second < 8; second++) {
				if (first + second < 2) continue;
				const blocks = `${first} and ${second} blocks`;
				const atStart = new Stream().tone(first).lose(1).tone(second).silence(1).tone();
				assert.throws(() => atStart.check(1), /: (breaks|shifted by)/, `${blocks} at the start`);
				const atEnd = new Stream().tone().silence(1).tone(second).lose(1).tone(first);
				assert.throws(() => atEnd.check(1), /: (breaks|shifted by)/, `${blocks} at the end`);
			}
		}
	});

	it('finds the length of a fade also when the listener comes with a late block', () => {
		const stream = new Stream().tone(20).silence(1).tone(20).fade().silence(200);
		for (let frames = 0; frames < 30 * BLOCK_FRAMES; frames += 41) {
			const { seconds, breaks, remainder } = measureFade(stream.heard(frames));
			assert.ok(Math.abs(seconds - 1) < 0.1, `${seconds} s from ${frames} on`);
			assert.ok(breaks.length <= 3 && remainder === 0);
		}
	});

	it('fails on more than 80 ms of silence in a row, also when it was counted', () => {
		new Stream().tone().silence(15).tone().check(15);
		assert.throws(() => new Stream().tone().silence(17).tone().check(17), /silent for too long/);
	});
});
