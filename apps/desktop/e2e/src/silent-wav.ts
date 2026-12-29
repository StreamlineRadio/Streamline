const SAMPLE_RATE = 48_000;

/** A 16-bit stereo WAV of silence: the deck plays it, and nothing else about it matters. */
export const silentWav = (seconds: number): Buffer => {
	const dataBytes = seconds * SAMPLE_RATE * 4;
	const header = Buffer.alloc(44);
	header.write('RIFF', 0);
	header.writeUInt32LE(36 + dataBytes, 4);
	header.write('WAVEfmt ', 8);
	header.writeUInt32LE(16, 16);
	header.writeUInt16LE(1, 20);
	header.writeUInt16LE(2, 22);
	header.writeUInt32LE(SAMPLE_RATE, 24);
	header.writeUInt32LE(SAMPLE_RATE * 4, 28);
	header.writeUInt16LE(4, 32);
	header.writeUInt16LE(16, 34);
	header.write('data', 36);
	header.writeUInt32LE(dataBytes, 40);
	return Buffer.concat([header, Buffer.alloc(dataBytes)]);
};

const infoChunk = (id: string, text: string): Buffer => {
	const value = Buffer.from(`${text}\0`);
	const padded = value.length % 2 === 0 ? value : Buffer.concat([value, Buffer.alloc(1)]);
	const header = Buffer.alloc(8);
	header.write(id, 0);
	header.writeUInt32LE(value.length, 4);
	return Buffer.concat([header, padded]);
};

/** The silent WAV with a title, an artist and maybe an album in its INFO tags, which the library reads. */
export const taggedSilentWav = (
	seconds: number,
	title: string,
	artist: string,
	album?: string
): Buffer => {
	const wav = silentWav(seconds);
	const info = Buffer.concat([
		Buffer.from('INFO'),
		infoChunk('INAM', title),
		infoChunk('IART', artist),
		...(album ? [infoChunk('IPRD', album)] : [])
	]);
	const list = Buffer.alloc(8);
	list.write('LIST', 0);
	list.writeUInt32LE(info.length, 4);
	const tagged = Buffer.concat([wav.subarray(0, 36), list, info, wav.subarray(36)]);
	tagged.writeUInt32LE(tagged.length - 8, 4);
	return tagged;
};
