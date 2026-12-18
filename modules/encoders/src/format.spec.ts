import { describe, expect, it } from 'vitest';
import { liveStatus } from './fake-host';
import { droppedSeconds, formatBytes, formatDuration, formatSeconds } from './format';

describe('formatDuration', () => {
	it('shows hours, minutes and seconds', () => {
		expect(formatDuration(3725.9)).toBe('01:02:05');
	});

	it('keeps counting hours past a day', () => {
		expect(formatDuration(100 * 3600)).toBe('100:00:00');
	});
});

describe('formatBytes', () => {
	it('uses the largest unit below 1024 of it', () => {
		expect(formatBytes(512, 'en')).toBe('512 B');
		expect(formatBytes(1536, 'en')).toBe('1.5 KB');
		expect(formatBytes(5 * 1024 * 1024 * 1024 * 1024, 'en')).toBe('5,120 GB');
	});

	it('uses the decimal mark of the locale', () => {
		expect(formatBytes(1536, 'nl')).toBe('1,5 KB');
	});
});

describe('droppedSeconds', () => {
	it('adds the frames the PCM ring dropped and the bytes the byte ring dropped', () => {
		const status = liveStatus({ dropoutsPcm: 24000, dropoutsNet: 32000, bitrateKbps: 128 });

		expect(droppedSeconds(status)).toBe(0.5 + 2);
	});

	it('counts no network seconds without a bitrate', () => {
		expect(droppedSeconds(liveStatus({ dropoutsPcm: 0, dropoutsNet: 100, bitrateKbps: 0 }))).toBe(
			0
		);
	});
});

describe('formatSeconds', () => {
	it('shows one decimal', () => {
		expect(formatSeconds(2.5, 'en')).toBe('2.5 s');
		expect(formatSeconds(0, 'nl')).toBe('0,0 s');
	});
});
