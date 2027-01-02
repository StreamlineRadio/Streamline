import { afterEach, describe, expect, it } from 'vitest';
import type { ListedModule_Serialize } from '../lib/bindings';
import { overwriteGetLocale } from '../paraglide/runtime.js';
import { addableModules } from './addable-modules';

const size = { width: 480, height: 208 };
const module = (overrides: Partial<ListedModule_Serialize> = {}): ListedModule_Serialize => ({
	builtIn: false,
	enabled: true,
	hidden: false,
	name: null,
	windowSize: size,
	author: null,
	version: null,
	sha256: null,
	hasWindows: true,
	status: 'running',
	stop: null,
	...overrides
});
const names = (modules: Record<string, ListedModule_Serialize>) =>
	addableModules(modules).map(({ name }) => name);

describe('the modules to add a window of', () => {
	afterEach(() => overwriteGetLocale(() => 'en'));

	const modules = {
		'streamline.local-output': module({ builtIn: true }),
		'streamline.deck': module({ builtIn: true }),
		'com.alice.jingles': module({ name: { en: 'Jingles', nl: 'Deuntjes' } }),
		'com.bob.clock': module({ name: { en: 'Clock' } })
	};

	it('are in the order of their names, in the language of the app', () => {
		expect(names(modules)).toEqual(['Clock', 'Deck', 'Jingles', 'Local Output']);

		overwriteGetLocale(() => 'nl');

		expect(names(modules)).toEqual(['Clock', 'Deck', 'Deuntjes', 'Lokale uitvoer']);
	});

	it('come with their id and the size of a new window', () => {
		expect(addableModules({ 'streamline.deck': module() })).toEqual([
			{ id: 'streamline.deck', name: 'Deck', size }
		]);
	});

	it('do not include one that is off, hidden or without a window', () => {
		expect(
			names({
				'com.alice.off': module({ enabled: false }),
				'com.alice.hidden': module({ hidden: true }),
				'com.alice.headless': module({ windowSize: null }),
				'com.alice.on': module()
			})
		).toEqual(['com.alice.on']);
	});
});
