import { describe, expect, it } from 'vitest';
import * as forPlugins from './index';

describe('what the package has for plugins', () => {
	it('is only what stays for a whole major version', () => {
		expect(Object.keys(forPlugins).sort()).toEqual([
			'ContextMenu',
			'IconButton',
			'LevelMeter',
			'Modal',
			'NumberField',
			'SelectField',
			'SongRow',
			'TextField',
			'followState'
		]);
	});
});
