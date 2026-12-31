import { silentWav } from './silent-wav.ts';

export const SAMPLE_RATE = 48_000;
/**
 * A lost block of the engine, 256 frames, shifts this tone. Only 375 lost blocks, 2 s, add up to
 * whole periods. For 440 Hz that is 75.
 */
export const TONE_HZ = 512;
const AMPLITUDE = 0.5;

/** A 16-bit stereo WAV of a sine at half of full scale, about -9 dBFS: something the meters show. */
export const toneWav = (seconds: number): Buffer => {
	const wav = silentWav(seconds);
	for (let frame = 0; frame < seconds * SAMPLE_RATE; frame++) {
		const sample = Math.round(
			Math.sin((2 * Math.PI * TONE_HZ * frame) / SAMPLE_RATE) * AMPLITUDE * 32_767
		);
		wav.writeInt16LE(sample, 44 + frame * 4);
		wav.writeInt16LE(sample, 44 + frame * 4 + 2);
	}
	return wav;
};
