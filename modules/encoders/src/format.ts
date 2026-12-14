import type { EncoderStatus } from './types';

const ENGINE_SAMPLE_RATE = 48_000;
const BYTE_UNITS = ['B', 'KB', 'MB', 'GB'];

/** `hh:mm:ss`, hours past 99 included. */
export function formatDuration(totalSeconds: number): string {
	const seconds = Math.floor(totalSeconds);
	const parts = [Math.floor(seconds / 3600), Math.floor((seconds % 3600) / 60), seconds % 60];
	return parts.map((part) => String(part).padStart(2, '0')).join(':');
}

export function formatBytes(bytes: number, locale: string): string {
	let value = bytes;
	let unit = 0;
	while (value >= 1024 && unit < BYTE_UNITS.length - 1) {
		value /= 1024;
		unit++;
	}
	const number = new Intl.NumberFormat(locale, { maximumFractionDigits: unit === 0 ? 0 : 1 });
	return `${number.format(value)} ${BYTE_UNITS[unit]}`;
}

/** The audio both rings dropped, as seconds: the PCM ring counts frames, the byte ring bytes. */
export function droppedSeconds(status: EncoderStatus): number {
	const bytesPerSecond = (status.bitrateKbps * 1000) / 8;
	const netSeconds = bytesPerSecond > 0 ? status.dropoutsNet / bytesPerSecond : 0;
	return status.dropoutsPcm / ENGINE_SAMPLE_RATE + netSeconds;
}

export function formatSeconds(seconds: number, locale: string): string {
	const number = new Intl.NumberFormat(locale, {
		minimumFractionDigits: 1,
		maximumFractionDigits: 1
	});
	return `${number.format(seconds)} s`;
}
