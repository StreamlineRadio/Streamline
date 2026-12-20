import { describe, expect, it } from 'vitest';
import { formatDuration } from './duration';

describe('formatDuration', () => {
	it.each([
		[0, '0:00'],
		[5.4, '0:05'],
		[59.6, '1:00'],
		[185, '3:05'],
		[3599.5, '1:00:00'],
		[3723, '1:02:03']
	])('shows %d seconds as %s', (durationSec, expected) => {
		expect(formatDuration(durationSec)).toBe(expected);
	});
});
