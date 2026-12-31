import { describe, expect, it } from 'vitest';
import { modulePageStates, watchModulePage } from './module-pages';

describe('modulePageStates', () => {
	it('keeps watching the frame of a window while its settings dialog has one, and after', () => {
		let inWindow: 'alive' | 'hung' = 'hung';
		const stopWindow = watchModulePage('jingles-1', () => inWindow);
		const stopSettings = watchModulePage('jingles-1', () => 'alive');
		expect(modulePageStates()).toEqual({ 'jingles-1': 'hung' });

		inWindow = 'alive';
		stopSettings();
		expect(modulePageStates()).toEqual({ 'jingles-1': 'alive' });

		stopWindow();
		expect(modulePageStates()).toEqual({});
	});
});
