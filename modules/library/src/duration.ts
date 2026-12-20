/** `3:05`, or `1:02:03` from an hour on. */
export function formatDuration(durationSec: number): string {
	const wholeSeconds = Math.round(durationSec);
	const hours = Math.floor(wholeSeconds / 3600);
	const minutes = Math.floor(wholeSeconds / 60) % 60;
	const seconds = String(wholeSeconds % 60).padStart(2, '0');
	return hours > 0
		? `${hours}:${String(minutes).padStart(2, '0')}:${seconds}`
		: `${minutes}:${seconds}`;
}
