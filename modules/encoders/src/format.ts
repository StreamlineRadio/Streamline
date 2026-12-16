import { m } from './paraglide/messages.js';
import type { Locale } from './paraglide/runtime.js';
import type { EncoderStatus } from './types';

const ENGINE_SAMPLE_RATE = 48_000;
const BYTE_SIZES = [
	m.encoders_size_bytes,
	m.encoders_size_kilobytes,
	m.encoders_size_megabytes,
	m.encoders_size_gigabytes
];

/** `hh:mm:ss`, hours past 99 included. */
export function formatDuration(totalSeconds: number): string {
	const seconds = Math.floor(totalSeconds);
	const parts = [Math.floor(seconds / 3600), Math.floor((seconds % 3600) / 60), seconds % 60];
	return parts.map((part) => String(part).padStart(2, '0')).join(':');
}

export function formatBytes(bytes: number, locale: Locale): string {
	let value = bytes;
	let unit = 0;
	while (value >= 1024 && unit < BYTE_SIZES.length - 1) {
		value /= 1024;
		unit++;
	}
	const number = new Intl.NumberFormat(locale, { maximumFractionDigits: unit === 0 ? 0 : 1 });
	return BYTE_SIZES[unit]({ value: number.format(value) }, { locale });
}

/** The audio both rings dropped, as seconds: the PCM ring counts frames, the byte ring bytes. */
export function droppedSeconds(status: EncoderStatus): number {
	const bytesPerSecond = (status.bitrateKbps * 1000) / 8;
	const netSeconds = bytesPerSecond > 0 ? (status.dropoutsNet ?? 0) / bytesPerSecond : 0;
	return (status.dropoutsPcm ?? 0) / ENGINE_SAMPLE_RATE + netSeconds;
}

export function formatSeconds(seconds: number, locale: Locale): string {
	const number = new Intl.NumberFormat(locale, {
		minimumFractionDigits: 1,
		maximumFractionDigits: 1
	});
	return m.encoders_duration_seconds({ value: number.format(seconds) }, { locale });
}
