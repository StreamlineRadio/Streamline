/** `m:ss.t`, rounded down, so the display never runs ahead of what plays. */
export function formatTime(seconds: number): string {
	// 2.3 * 10 is 22.999999999999996.
	const tenths = Math.floor(seconds * 10 + 1e-9);
	const minutes = Math.floor(tenths / 600);
	const wholeSeconds = Math.floor(tenths / 10) % 60;
	return `${minutes}:${wholeSeconds.toString().padStart(2, '0')}.${tenths % 10}`;
}
