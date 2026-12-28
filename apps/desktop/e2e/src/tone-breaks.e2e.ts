import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { assertOnlyLateBlocks, BLOCK_FRAMES, measureTone } from './tone-breaks.ts';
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

	check(lateBlocks: number): void {
		assertOnlyLateBlocks(measureTone(Float32Array.from(this.#samples)), lateBlocks);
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
			assert.throws(() => withTenLateBlocks().check(lateBlocks), /breaks|no late block explains/);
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
		assert.throws(() => new Stream().tone().lose(1).silence(1).tone().check(0), /breaks/);
	});

	it('fails on more than 80 ms of silence in a row, also when it was counted', () => {
		new Stream().tone().silence(15).tone().check(15);
		assert.throws(() => new Stream().tone().silence(17).tone().check(17), /silent for too long/);
	});
});
