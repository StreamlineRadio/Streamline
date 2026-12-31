const AAC_FRAME = 1024;
const ADTS_SAMPLE_RATES = [
	96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
	7_350
];

/**
 * The options that every build has, the same as in compile.sh. A new one has to go in both on purpose: FFmpeg doesn't
 * say for every library that it isn't LGPL.
 */
export const OPTIONS: readonly string[] = [
	'--disable-everything',
	'--disable-autodetect',
	'--disable-iconv',
	'--disable-network',
	'--disable-x86asm',
	'--disable-doc',
	'--disable-debug',
	'--disable-programs',
	'--disable-avdevice',
	'--disable-swscale',
	'--enable-ffmpeg',
	'--enable-demuxer=pcm_f32le',
	'--enable-decoder=pcm_f32le',
	'--enable-filter=aresample',
	'--enable-encoder=aac',
	'--enable-muxer=adts',
	'--enable-protocol=pipe'
];

/** The options that only some platforms have. They say how to compile, and none of them adds a part. */
const PLATFORM_OPTIONS: readonly string[] = [
	'--enable-cross-compile',
	'--target-os=mingw32',
	'--target-os=darwin',
	'--arch=x86_64',
	'--arch=arm64',
	'--cross-prefix=x86_64-w64-mingw32-',
	"--cc='clang -arch arm64'",
	"--cc='clang -arch x86_64'",
	'--disable-pthreads',
	'--enable-w32threads',
	'--disable-stripping',
	'--disable-armv8',
	'--disable-arm-crc',
	'--disable-pmull',
	"--extra-cflags='-mmacosx-version-min=11.0'",
	"--extra-cflags='-mmacosx-version-min=10.13'",
	"--extra-ldflags='-static -s -Wl,--no-insert-timestamp'",
	"--extra-ldflags='-mmacosx-version-min=11.0 -Wl,-dead_strip_dylibs'",
	"--extra-ldflags='-mmacosx-version-min=10.13 -Wl,-dead_strip_dylibs'"
];

/** Everything this FFmpeg may have, by the option that lists it. */
const ALLOWED = {
	encoders: ['aac'],
	decoders: ['pcm_f32le'],
	muxers: ['adts'],
	demuxers: ['f32le'],
	protocols: ['pipe']
} as const;

type Kind = keyof typeof ALLOWED;
export const KINDS = Object.keys(ALLOWED) as Kind[];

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

	const options = answers.buildconf
		.split(/\r?\n/)
		.map((line) => line.trim())
		.filter((line) => line.startsWith('--'));
	for (const option of options)
		if (!OPTIONS.includes(option) && !PLATFORM_OPTIONS.includes(option))
			problems.push(`-buildconf has ${option}, which it may not have`);
	for (const option of OPTIONS)
		if (!options.includes(option)) problems.push(`-buildconf does not have ${option}`);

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
