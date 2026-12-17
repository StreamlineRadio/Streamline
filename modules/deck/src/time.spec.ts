import { describe, expect, it } from 'vitest';
import { formatTime } from './time';

describe('formatTime', () => {
	it('shows minutes, seconds and tenths', () => {
		expect(formatTime(0)).toBe('0:00.0');
		expect(formatTime(5.25)).toBe('0:05.2');
		expect(formatTime(65.99)).toBe('1:05.9');
		expect(formatTime(3725.4)).toBe('62:05.4');
	});

	it('does not lose a tenth to floating point', () => {
		expect(formatTime(2.3)).toBe('0:02.3');
	});
});
