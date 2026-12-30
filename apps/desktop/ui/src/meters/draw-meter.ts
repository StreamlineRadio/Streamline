import { shareOf, type ChannelPicture } from '@streamline/components/internal';
import type { Theme } from '../lib/theme';
import type { Rect } from '../windows/geometry';

const CHANNEL_GAP = 1;
const CORNER_RADIUS = 4;
/** A dark line of one pixel after every three. */
const SEGMENT = 4;
const MARKER = 2;
const BAR_COLORS = [
	[0, '--color-success-600'],
	[0.62, '--color-success-400'],
	[0.8, '--color-warning-500'],
	[0.94, '--color-danger-500']
] as const;

/**
 * Draws a meter in `box`, as `DbMeter` looks: it goes up when it is higher than wide, and otherwise
 * to the right. Only what is in `shown` is drawn, and a box of any size takes no longer than that.
 */
export function drawMeter(
	context: CanvasRenderingContext2D,
	{ box, shown }: { box: Rect; shown: Rect },
	channels: readonly ChannelPicture[],
	theme: Theme
) {
	const isUpright = box.height >= box.width;
	const [length, breadth] = isUpright ? [box.height, box.width] : [box.width, box.height];
	const channelBreadth = Math.max(0, (breadth - CHANNEL_GAP) / 2);

	/** From and to are along the meter, from where it starts. */
	const part = (channel: number, from: number, to: number): [number, number, number, number] => {
		const across = channel * (channelBreadth + CHANNEL_GAP);
		return isUpright
			? [box.x + across, box.y + length - to, channelBreadth, to - from]
			: [box.x + from, box.y + across, to - from, channelBreadth];
	};
	const barColors = isUpright
		? context.createLinearGradient(0, box.y + length, 0, box.y)
		: context.createLinearGradient(box.x, 0, box.x + length, 0);
	for (const [at, color] of BAR_COLORS) barColors.addColorStop(at, theme[color] ?? '');

	// The lines count from the top, or from the left.
	const edge = isUpright ? box.y : box.x;
	const [shownFrom, shownTo] = isUpright
		? [shown.y - edge, shown.y - edge + shown.height]
		: [shown.x - edge, shown.x - edge + shown.width];
	const firstLine = Math.max(0, Math.floor(shownFrom / SEGMENT)) * SEGMENT + SEGMENT - 1;
	const mostLines = Math.ceil((shownTo - shownFrom) / SEGMENT) + 1;

	for (const [channel, { barDb, heldDb, isClipping }] of channels.entries()) {
		context.save();
		context.beginPath();
		context.rect(shown.x, shown.y, shown.width, shown.height);
		context.clip();
		context.beginPath();
		context.roundRect(...part(channel, 0, length), CORNER_RADIUS);
		context.clip();

		context.fillStyle = theme['--color-primary-800'] ?? '';
		context.fillRect(...part(channel, 0, length));
		context.fillStyle = barColors;
		context.fillRect(...part(channel, 0, shareOf(barDb) * length));
		context.fillStyle = theme['--color-primary-950'] ?? '';
		for (let i = 0; i < mostLines; i++) {
			const line = firstLine + i * SEGMENT;
			if (line >= Math.min(length, shownTo)) break;
			const from = isUpright ? length - line - 1 : line;
			context.fillRect(...part(channel, from, from + 1));
		}
		const held = shareOf(heldDb) * length;
		context.fillStyle = theme[isClipping ? '--color-danger-400' : '--color-primary-300'] ?? '';
		if (isClipping) {
			context.shadowColor = theme['--color-danger-500'] ?? '';
			context.shadowBlur = 4;
		}
		context.fillRect(...part(channel, held - MARKER / 2, held + MARKER / 2));
		context.restore();
	}
}
