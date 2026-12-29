import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { expectedFrames, licenseProblems, readAdts, type Answers } from './check.ts';

// The start of what real builds of FFmpeg 9.1 print for -L.
const LGPL = `ffmpeg is free software; you can redistribute it and/or
modify it under the terms of the GNU Lesser General Public
License as published by the Free Software Foundation; either
version 2.1 of the License, or (at your option) any later version.

ffmpeg is distributed in the hope that it will be useful,
but WITHOUT ANY WARRANTY; without even the implied warranty of
MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the GNU
Lesser General Public License for more details.
`;
const GPL = `ffmpeg is free software; you can redistribute it and/or modify
it under the terms of the GNU General Public License as published by
the Free Software Foundation; either version 2 of the License, or
(at your option) any later version.
`;
const VERSION3 = `ffmpeg is free software; you can redistribute it and/or modify
it under the terms of the GNU Lesser General Public License as published by
the Free Software Foundation; either version 3 of the License, or
(at your option) any later version.
`;
const NONFREE = `This version of ffmpeg has nonfree parts compiled in.
Therefore it is not legally redistributable.
`;

const codecs = (lines: string): string => ` V..... = Video
 A..... = Audio
 .....D = Supports direct rendering method 1
 ------
${lines}`;
const formats = (line: string): string => ` D.. = Demuxing supported
 .E. = Muxing supported
 ---
${line}`;

const ours: Answers = {
	L: LGPL,
	buildconf: `
  configuration:
    --disable-everything
    --disable-autodetect
    --enable-ffmpeg
    --enable-encoder=aac
    --extra-ldflags='-static -s'
`,
	encoders: codecs(' A....D aac                  AAC (Advanced Audio Coding)\n'),
	decoders: codecs(' A....D pcm_f32le            PCM 32-bit floating point little-endian\n'),
	muxers: formats('  E  adts            ADTS AAC (Advanced Audio Coding)\n'),
	demuxers: formats(' D   f32le           PCM 32-bit floating-point little-endian\n'),
	protocols: 'Supported file protocols:\nInput:\n  pipe\nOutput:\n  pipe\n'
};
const withOption = (option: string): string => ours.buildconf + `    ${option}\n`;

describe('licenseProblems', () => {
	it('accepts the build that Streamline ships', () => {
		assert.deepEqual(licenseProblems(ours), []);
	});

	it('accepts it with the line ends of Windows', () => {
		const onWindows = Object.fromEntries(
			Object.entries(ours).map(([option, text]) => [option, text.replaceAll('\n', '\r\n')])
		) as Answers;
		assert.deepEqual(licenseProblems(onWindows), []);
	});

	for (const [name, L, option] of [
		['a GPL build', GPL, '--enable-gpl'],
		['a version 3 build', VERSION3, '--enable-version3'],
		['a non-free build', NONFREE, '--enable-nonfree']
	]) {
		it(`refuses ${name} for what -L says`, () => {
			assert.notDeepEqual(licenseProblems({ ...ours, L }), []);
		});

		it(`refuses ${name} for its options`, () => {
			assert.deepEqual(licenseProblems({ ...ours, buildconf: withOption(option) }), [
				`-buildconf has ${option}`
			]);
		});
	}

	it('refuses libfdk_aac for its option and for its encoder', () => {
		const encoders = `${ours.encoders} A....D libfdk_aac           Fraunhofer FDK AAC (codec aac)\n`;
		assert.deepEqual(
			licenseProblems({ ...ours, buildconf: withOption('--enable-libfdk-aac'), encoders }),
			['-buildconf has --enable-libfdk-aac', '-encoders has libfdk_aac, which it may not have']
		);
	});

	it('refuses a build that may pick up libraries of the computer', () => {
		const buildconf = ours.buildconf.replace('    --disable-autodetect\n', '');
		assert.deepEqual(licenseProblems({ ...ours, buildconf }), [
			'-buildconf does not have --disable-autodetect'
		]);
	});

	it('refuses anything beside what the encoding needs', () => {
		const protocols = 'Supported file protocols:\nInput:\n  file\n  pipe\nOutput:\n  pipe\n';
		assert.deepEqual(licenseProblems({ ...ours, protocols }), [
			'-protocols has file, which it may not have'
		]);
	});

	it('refuses a program that says nothing', () => {
		const silent = Object.fromEntries(Object.keys(ours).map((option) => [option, ''])) as Answers;
		assert.equal(licenseProblems(silent).length, 8);
	});
});

/** One frame of AAC-LC at 48 kHz in stereo, with `payload` bytes after the header. */
const adtsFrame = (payload: number): Buffer => {
	const length = 7 + payload;
	return Buffer.concat([
		Buffer.from([
			0xff,
			0xf1,
			0b01_0011_0_0,
			0b10_0000_00 | (length >> 11),
			(length >> 3) & 0xff,
			((length & 7) << 5) | 0x1f,
			0xfc
		]),
		Buffer.alloc(payload, 0x55)
	]);
};

describe('readAdts', () => {
	it('counts the frames and reads their format', () => {
		assert.deepEqual(readAdts(Buffer.concat([adtsFrame(300), adtsFrame(5), adtsFrame(2000)])), {
			frames: 3,
			objectType: 2,
			sampleRate: 48_000,
			channels: 2
		});
	});

	it('refuses a cut off frame, a cut off header and other bytes', () => {
		assert.throws(() => readAdts(adtsFrame(300).subarray(0, 200)), /isn't whole/);
		assert.throws(() => readAdts(Buffer.concat([adtsFrame(300), Buffer.from([0xff])])), /cut off/);
		assert.throws(() => readAdts(Buffer.from('not an ADTS stream')), /no ADTS header/);
	});
});

describe('expectedFrames', () => {
	it('has one frame in front and fills up the last one', () => {
		assert.equal(expectedFrames(1024), 2);
		assert.equal(expectedFrames(1025), 3);
	});
});
