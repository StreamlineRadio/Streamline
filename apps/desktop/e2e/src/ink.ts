import { inflateSync } from 'node:zlib';
import type { RunningApp } from './app.ts';

interface Picture {
	width: number;
	height: number;
	channels: number;
	pixels: Buffer;
}

const paeth = (left: number, up: number, upLeft: number) => {
	const estimate = left + up - upLeft;
	const distances = [left, up, upLeft].map((neighbour) => Math.abs(estimate - neighbour));
	return [left, up, upLeft][distances.indexOf(Math.min(...distances))];
};

/** Reads a PNG of 8 bits per channel, RGB or RGBA, without interlacing: what a screenshot is. */
export const decodePng = (file: Buffer): Picture => {
	const idat: Buffer[] = [];
	let header: Buffer | undefined;
	for (let at = 8; at < file.length;) {
		const length = file.readUInt32BE(at);
		const type = file.toString('ascii', at + 4, at + 8);
		const data = file.subarray(at + 8, at + 8 + length);
		if (type === 'IHDR') header = data;
		if (type === 'IDAT') idat.push(data);
		at += length + 12;
	}
	if (!header || header[8] !== 8 || header[12] !== 0 || ![2, 6].includes(header[9])) {
		throw new Error('only an 8-bit RGB or RGBA PNG without interlacing can be read');
	}
	const width = header.readUInt32BE(0);
	const height = header.readUInt32BE(4);
	const channels = header[9] === 6 ? 4 : 3;
	const stride = width * channels;
	const raw = inflateSync(Buffer.concat(idat));
	const pixels = Buffer.alloc(stride * height);
	for (let row = 0; row < height; row++) {
		const filter = raw[row * (stride + 1)];
		for (let column = 0; column < stride; column++) {
			const left = column >= channels ? pixels[row * stride + column - channels] : 0;
			const up = row > 0 ? pixels[(row - 1) * stride + column] : 0;
			const upLeft =
				row > 0 && column >= channels ? pixels[(row - 1) * stride + column - channels] : 0;
			const filtered = raw[row * (stride + 1) + 1 + column];
			const predicted = [0, left, up, (left + up) >> 1, paeth(left, up, upLeft)][filter];
			pixels[row * stride + column] = (filtered + predicted) & 0xff;
		}
	}
	return { width, height, channels, pixels };
};

/** How far a pixel may be from the background and still count as background. */
const BACKGROUND_TOLERANCE = 64;

export interface SpaceAroundText {
	/** From the top edge of the message to the top of its letters, in CSS px. */
	above: number;
	/** From the bottom of its letters (or of its button) to the bottom edge of the message, in CSS px. */
	below: number;
}

/**
 * The space above and below what a message says, measured on what is painted: the rows of the
 * message's screenshot where its text column has anything but the background. The edges are the
 * inner edges of the border, so a line at the bottom counts as the end of the message.
 */
export const spaceAroundText = async (
	app: RunningApp,
	toastSelector: string
): Promise<SpaceAroundText> => {
	const measured = await app.ui.executeScript<{
		width: number;
		borderTop: number;
		borderBottom: number;
		column: { left: number; right: number };
		background: number[];
	}>(
		`const toast = document.querySelector(arguments[0]);
		const box = toast.getBoundingClientRect();
		const column = toast.querySelector(':scope > .min-w-0').getBoundingClientRect();
		const style = getComputedStyle(toast);
		return {
			width: box.width,
			borderTop: parseFloat(style.borderTopWidth),
			borderBottom: parseFloat(style.borderBottomWidth),
			column: { left: column.left - box.left, right: column.right - box.left },
			background: style.backgroundColor.match(/\\d+/g).slice(0, 3).map(Number)
		};`,
		toastSelector
	);
	const picture = decodePng(await app.ui.screenshot(toastSelector));
	const scale = picture.width / measured.width;
	const top = Math.round(measured.borderTop * scale);
	const bottom = picture.height - Math.round(measured.borderBottom * scale);
	const left = Math.ceil(measured.column.left * scale);
	const right = Math.floor(measured.column.right * scale);
	const hasInk = (row: number) => {
		for (let column = left; column < right; column++) {
			const start = (row * picture.width + column) * picture.channels;
			if (
				measured.background.some(
					(value, channel) =>
						Math.abs(picture.pixels[start + channel] - value) > BACKGROUND_TOLERANCE
				)
			) {
				return true;
			}
		}
		return false;
	};
	let first = top;
	while (first < bottom && !hasInk(first)) first++;
	let last = bottom - 1;
	while (last > first && !hasInk(last)) last--;
	if (first >= bottom) throw new Error(`nothing is painted in ${toastSelector}`);
	return { above: (first - top) / scale, below: (bottom - 1 - last) / scale };
};
