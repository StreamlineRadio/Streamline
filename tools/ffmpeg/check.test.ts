import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, symlinkSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { describe, it } from 'node:test';
import { expectedFrames, licenseProblems, OPTIONS, readAdts, type Answers } from './program.ts';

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

/** What -buildconf prints: every option on a line of its own. */
const buildconf = (options: readonly string[]): string =>
	`\n  configuration:\n${options.map((option) => `    ${option}\n`).join('')}`;

const ours: Answers = {
	L: LGPL,
	buildconf: buildconf(OPTIONS),
	encoders: codecs(' A....D aac                  AAC (Advanced Audio Coding)\n'),
	decoders: codecs(' A....D pcm_f32le            PCM 32-bit floating point little-endian\n'),
	muxers: formats('  E  adts            ADTS AAC (Advanced Audio Coding)\n'),
	demuxers: formats(' D   f32le           PCM 32-bit floating-point little-endian\n'),
	protocols: 'Supported file protocols:\nInput:\n  pipe\nOutput:\n  pipe\n'
};
const withOption = (option: string): string => buildconf([...OPTIONS, option]);

const PLATFORMS = {
	Windows: [
		...['--enable-cross-compile', '--target-os=mingw32', '--arch=x86_64'],
		...['--cross-prefix=x86_64-w64-mingw32-', '--disable-pthreads', '--enable-w32threads'],
		...['--disable-stripping', "--extra-ldflags='-static -s -Wl,--no-insert-timestamp'"]
	],
	'Apple silicon': [
		...['--disable-armv8', '--disable-arm-crc', '--disable-pmull', '--enable-cross-compile'],
		...['--target-os=darwin', '--arch=arm64', "--cc='clang -arch arm64'"],
		"--extra-cflags='-mmacosx-version-min=11.0'",
		"--extra-ldflags='-mmacosx-version-min=11.0 -Wl,-dead_strip_dylibs'"
	],
	'Intel Macs': [
		...['--enable-cross-compile', '--target-os=darwin', '--arch=x86_64'],
		"--cc='clang -arch x86_64'",
		"--extra-cflags='-mmacosx-version-min=10.13'",
		"--extra-ldflags='-mmacosx-version-min=10.13 -Wl,-dead_strip_dylibs'"
	]
};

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
				`-buildconf has ${option}, which it may not have`
			]);
		});
	}

	for (const [platform, options] of Object.entries(PLATFORMS))
		it(`accepts the options of the build for ${platform}`, () => {
			const answers = { ...ours, buildconf: buildconf([...OPTIONS, ...options]) };
			assert.deepEqual(licenseProblems(answers), []);
		});

	// FFmpeg prints the LGPL for these, also for decklink, which is in its own list of non-free libraries.
	for (const library of ['decklink', 'openssl', 'gnutls', 'ladspa', 'vapoursynth'])
		it(`refuses ${library}`, () => {
			assert.deepEqual(licenseProblems({ ...ours, buildconf: withOption(`--enable-${library}`) }), [
				`-buildconf has --enable-${library}, which it may not have`
			]);
		});

	it('refuses a library that comes in through the options of the linker', () => {
		const option = "--extra-ldflags='-static -s -lfdk-aac'";
		assert.deepEqual(licenseProblems({ ...ours, buildconf: withOption(option) }), [
			`-buildconf has ${option}, which it may not have`
		]);
	});

	it('refuses libfdk_aac for its option and for its encoder', () => {
		const encoders = `${ours.encoders} A....D libfdk_aac           Fraunhofer FDK AAC (codec aac)\n`;
		assert.deepEqual(
			licenseProblems({ ...ours, buildconf: withOption('--enable-libfdk-aac'), encoders }),
			[
				'-buildconf has --enable-libfdk-aac, which it may not have',
				'-encoders has libfdk_aac, which it may not have'
			]
		);
	});

	it('refuses a build that may pick up libraries of the computer', () => {
		const options = OPTIONS.filter((option) => option !== '--disable-autodetect');
		assert.deepEqual(licenseProblems({ ...ours, buildconf: buildconf(options) }), [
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
		assert.equal(licenseProblems(silent).length, 7 + OPTIONS.length);
	});
});

describe('OPTIONS', () => {
	it('has the options that compile.sh builds with', () => {
		const script = readFileSync(path.join(import.meta.dirname, 'compile.sh'), 'utf8');
		const options = /^configure_options=\(\n([^)]*)\)$/m.exec(script)?.[1].trim().split(/\s+/);
		assert.deepEqual([...OPTIONS].sort(), options?.sort());
	});
});

describe('check.ts', () => {
	it('also runs through a link, and never ends with 0 when it checked nothing', () => {
		const folder = mkdtempSync(path.join(tmpdir(), 'ffmpeg-check-'));
		try {
			const link = path.join(folder, 'link');
			// A junction is the one link to a folder that Windows lets everybody make.
			symlinkSync(import.meta.dirname, link, 'junction');
			for (const script of [import.meta.dirname, link].map((at) => path.join(at, 'check.ts'))) {
				assert.equal(spawnSync(process.execPath, [script]).status, 2);
				const missing = spawnSync(process.execPath, [script, path.join(folder, 'missing')]);
				assert.equal(missing.status, 1);
			}
		} finally {
			rmSync(folder, { recursive: true });
		}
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
