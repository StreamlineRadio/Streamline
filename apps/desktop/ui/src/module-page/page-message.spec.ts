import { describe, expect, it } from 'vitest';
import { isPageMessage } from './page-message';

describe('isPageMessage', () => {
	it.each(['opened', 'loaded', 'failed', 'used', 'focused', 'pressed', 'letGo'])(
		'takes a page that says %s',
		(event) => {
			expect(isPageMessage({ moduleId: 'com.alice.jingles', event })).toBe(true);
		}
	);

	it.each([
		['nothing', undefined],
		['null', null],
		['a string', 'loaded'],
		['an object without a module', { event: 'loaded' }],
		['a module id that is no string', { moduleId: 7, event: 'loaded' }],
		['an event it does not know', { moduleId: 'com.alice.jingles', event: 'toString' }],
		['an event that is no string', { moduleId: 'com.alice.jingles', event: ['loaded'] }]
	])('refuses %s', (_name, data) => {
		expect(isPageMessage(data)).toBe(false);
	});
});
