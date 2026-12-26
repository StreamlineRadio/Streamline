import { describe, expect, it } from 'vitest';
import { hiddenCharacter } from './shown-text';

/** The cases of `crates/plugin-api/src/text.rs`, which has the same rule for the manifest. */
describe('hiddenCharacter', () => {
	it.each([
		'\u{202e}ecila',
		'Alice\u{202c}',
		'\u{2066}Alice\u{2069}',
		'\u{200f}Alice',
		'\u{61c}Alice',
		'\u{200b}',
		'Al\u{200b}ice',
		'\u{2060}',
		'\u{feff}Alice',
		'Alice\u{2028}Bob',
		'Alice\u{2029}Bob',
		'Al\u{ad}ice',
		'\u{3164}',
		'\u{2800}',
		'\u{115f}\u{1160}',
		'\u{e0041}',
		'\u{fff9}Alice',
		'Alice\nBob',
		'Alice\tBob',
		'\u{85}Alice'
	])('finds the character nobody sees in %j', (text) => {
		expect(hiddenCharacter(text)).toBeDefined();
	});

	it.each([
		'\u{200d}',
		'\u{200c}\u{200d}',
		'\u{200d}Alice',
		'Alice\u{200c}',
		'Alice \u{200c}Bob',
		'Al\u{200d}\u{200d}ice',
		'\u{fe0f}',
		'\u{fe0f}Alice',
		'Al\u{200d}\u{fe0f}ice'
	])('takes a joiner only between two characters that show: %j', (text) => {
		expect(hiddenCharacter(text)).toBeDefined();
	});

	it.each([
		'Al\u{200d}ice',
		'Stream\u{200c}line',
		'Zo\u{eb}\u{200d}s',
		'e\u{301}\u{200c}clair',
		'ế\u{200d}t',
		'A\u{fe0f}lice',
		'Zoë\u{fe0f}',
		'Alice.\u{fe0f}',
		'1\u{fe0f}\u{200d}2'
	])('lets nothing hide between Latin letters: %j', (text) => {
		expect(hiddenCharacter(text)).toBeDefined();
	});

	it.each([
		'',
		"Zoë's Jingles & Co. (v2)",
		'می\u{200c}خواهم',
		'PDF\u{200c}ها',
		'ها\u{200c}2',
		'क्\u{200d}ष',
		'ジングル・プレーヤー',
		'징글',
		"ג'ינגלים",
		'e\u{301}clair',
		'Jingles\u{a0}: intro',
		'🎵 Jingles',
		'👩\u{200d}🚀',
		'❤\u{fe0f}\u{200d}🔥',
		'1\u{fe0f}\u{20e3}',
		'Jingles ©\u{fe0f} 2026',
		'👋🏽',
		'🇳🇱'
	])('takes a name in any language, or with an emoji: %j', (text) => {
		expect(hiddenCharacter(text)).toBeUndefined();
	});

	it('says which one it is', () => {
		expect(hiddenCharacter('Al\u{200b}i\u{202e}ce')).toBe('\u{200b}');
	});
});
