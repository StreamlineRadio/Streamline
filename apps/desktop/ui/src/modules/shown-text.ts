/**
 * The text as `<bdi>` would show it, for a place that takes no markup. The name of a module and a
 * title in Hebrew would otherwise change places, and a small dialog cuts off what comes last.
 */
export const isolated = (text: string) => `\u{2068}${text}\u{2069}`;

/**
 * The text without the characters that a user can't see, which make it look empty or like another
 * one. A tab or a line break becomes a space. The rule is the one for the texts in a manifest, which
 * refuses them: `shows_every_character` in `crates/plugin-api/src/text.rs` says why. Both have the
 * same tests.
 */
export function withoutHidden(text: string): string {
	const characters = [...text.replace(/[\t\n\v\f\r\u2028\u2029]/g, ' ')];
	let lastShown: string | undefined;
	const shown = characters.filter((character, index) => {
		if (JOINER.test(character)) {
			const after = characters[index + 1];
			if (lastShown === undefined || after === undefined) return false;
			const isBetweenLatin = LATIN.test(lastShown) && LATIN.test(after);
			return !/\s/u.test(after) && !INVISIBLE.test(after) && !isBetweenLatin;
		}
		if (SELECTOR.test(character)) {
			return lastShown !== undefined && (!LATIN.test(lastShown) || LATIN_EMOJI.test(lastShown));
		}
		if (INVISIBLE.test(character)) return false;
		lastShown = /\s/u.test(character) ? undefined : character;
		return true;
	});
	return shown.join('');
}

const JOINER = /[\u{200c}\u{200d}]/u;
const SELECTOR = /[\u{fe00}-\u{fe0f}]/u;
const LATIN =
	/[\0-\u{36f}\u{1e00}-\u{1eff}\u{2c60}-\u{2c7f}\u{a720}-\u{a7ff}\u{ab30}-\u{ab6f}\u{ff21}-\u{ff5a}]/u;
const LATIN_EMOJI = /[0-9#*©®]/u;
/** The list in Rust is the same: control characters, line separators, and those with no shape or a blank one. */
const INVISIBLE =
	/[\p{Cc}\p{Default_Ignorable_Code_Point}\u{2028}\u{2029}\u{2800}\u{fff9}-\u{fffb}]/u;
