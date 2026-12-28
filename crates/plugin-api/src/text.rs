use std::collections::BTreeMap;

use serde::Deserialize;

const MAX_LINE_LENGTH: usize = 100;

const FALLBACK_LANGUAGE: &str = "en";

/// A text of a module that the app shows, in the languages the module has it in. In the manifest
/// it is a text, or a table with a text per language that has at least English.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "TextInManifest")]
pub struct Text {
    by_language: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(
    untagged,
    expecting = "expected a text, or one per language such as { en = \"Folder\", nl = \"Map\" }"
)]
enum TextInManifest {
    InEveryLanguage(String),
    PerLanguage(BTreeMap<String, String>),
}

impl Text {
    /// Every language it is in, with the text in it.
    pub fn by_language(&self) -> &BTreeMap<String, String> {
        &self.by_language
    }

    /// The text for a language such as `nl`, or the English one when the module has none for it.
    pub fn in_language(&self, language: &str) -> &str {
        self.by_language
            .get(language)
            .unwrap_or(&self.by_language[FALLBACK_LANGUAGE])
    }

    /// The most characters it has in any language.
    pub(crate) fn longest(&self) -> usize {
        self.by_language
            .values()
            .map(|line| line.chars().count())
            .max()
            .unwrap_or_default()
    }
}

impl TryFrom<TextInManifest> for Text {
    type Error = String;

    fn try_from(text: TextInManifest) -> Result<Self, Self::Error> {
        let by_language = match text {
            TextInManifest::InEveryLanguage(line) => {
                BTreeMap::from([(FALLBACK_LANGUAGE.to_owned(), line)])
            }
            TextInManifest::PerLanguage(by_language) => by_language,
        };
        for (language, line) in &by_language {
            if !is_language(language) {
                return Err(format!(
                    "{language:?} is not a language such as \"en\" or \"pt-BR\""
                ));
            }
            check_line(line)?;
        }
        if !by_language.contains_key(FALLBACK_LANGUAGE) {
            return Err(format!(
                "`{FALLBACK_LANGUAGE}` is missing: a text per language needs at least English"
            ));
        }
        Ok(Text { by_language })
    }
}

/// Whether the app can show the text as it is: on one line, and with no character that a user can't
/// see. Those make a name look empty or like another one, for example in the question before an
/// install.
pub(crate) fn check_line(text: &str) -> Result<(), String> {
    let is_line = !text.trim().is_empty()
        && text.chars().count() <= MAX_LINE_LENGTH
        && shows_every_character(text);
    is_line.then_some(()).ok_or_else(|| {
        format!(
            "{text:?} is not a text the app can show: one line of 1 to {MAX_LINE_LENGTH} \
             characters, without invisible ones"
        )
    })
}

pub(crate) fn shows_every_character(text: &str) -> bool {
    without_hidden_characters(text).len() == text.len()
}

/// The text without the characters that a user can't see and those that turn its direction.
///
/// Joiners are invisible too, but Persian, Hindi and many emoji can't be written without them.
/// They only count between two characters that show, and a selector, which picks the form of the
/// character before it, only after one. Latin text needs neither, so there they only hide.
pub fn without_hidden_characters(text: &str) -> String {
    let mut last_shown: Option<char> = None;
    let mut shown = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        let stays = match character {
            '\u{200c}' | '\u{200d}' => match (last_shown, characters.peek()) {
                (Some(before), Some(&after)) => {
                    !after.is_whitespace()
                        && !is_invisible(after)
                        && !(is_latin(before) && is_latin(after))
                }
                _ => false,
            },
            '\u{fe00}'..='\u{fe0f}' => {
                last_shown.is_some_and(|before| !is_latin(before) || is_latin_emoji(before))
            }
            _ if is_invisible(character) => false,
            _ => {
                last_shown = (!character.is_whitespace()).then_some(character);
                true
            }
        };
        if stays {
            shown.push(character);
        }
    }
    shown
}

/// ASCII, the letters of the Latin script and the accents that go on them.
fn is_latin(character: char) -> bool {
    matches!(
        character,
        '\0'..='\u{36f}'
            | '\u{1e00}'..='\u{1eff}'
            | '\u{2c60}'..='\u{2c7f}'
            | '\u{a720}'..='\u{a7ff}'
            | '\u{ab30}'..='\u{ab6f}'
            | '\u{ff21}'..='\u{ff5a}'
    )
}

/// The characters among the Latin ones that a selector turns into an emoji, such as a keycap.
fn is_latin_emoji(character: char) -> bool {
    matches!(character, '0'..='9' | '#' | '*' | '©' | '®')
}

/// Control characters, line separators, characters that turn the direction of the text, and those
/// that Unicode gives no shape (`Default_Ignorable_Code_Point`) or a blank one.
fn is_invisible(character: char) -> bool {
    character.is_control()
        || matches!(
            character,
            '\u{ad}'
                | '\u{34f}'
                | '\u{61c}'
                | '\u{115f}'..='\u{1160}'
                | '\u{17b4}'..='\u{17b5}'
                | '\u{180b}'..='\u{180f}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{2800}'
                | '\u{3164}'
                | '\u{fe00}'..='\u{fe0f}'
                | '\u{feff}'
                | '\u{ffa0}'
                | '\u{fff0}'..='\u{fffb}'
                | '\u{1bca0}'..='\u{1bca3}'
                | '\u{1d173}'..='\u{1d17a}'
                | '\u{e0000}'..='\u{e0fff}'
        )
}

/// A language of two or three letters, with a region or a script after it if it needs one.
pub fn is_language(tag: &str) -> bool {
    let mut parts = tag.split('-');
    let language = parts.next().unwrap_or_default();
    (2..=3).contains(&language.len())
        && language.chars().all(|letter| letter.is_ascii_lowercase())
        && parts.all(|part| {
            !part.is_empty() && part.chars().all(|letter| letter.is_ascii_alphanumeric())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_with_a_character_nobody_sees_is_refused() {
        for text in [
            "\u{202e}ecila",
            "Alice\u{202c}",
            "\u{2066}Alice\u{2069}",
            "\u{200f}Alice",
            "\u{61c}Alice",
            "\u{200b}",
            "Al\u{200b}ice",
            "\u{2060}",
            "\u{feff}Alice",
            "Alice\u{2028}Bob",
            "Alice\u{2029}Bob",
            "Al\u{ad}ice",
            "\u{3164}",
            "\u{2800}",
            "\u{115f}\u{1160}",
            "\u{e0041}",
            "\u{fff9}Alice",
        ] {
            assert!(check_line(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn a_joiner_stands_between_two_characters_that_show() {
        for text in [
            "\u{200d}",
            "\u{200c}\u{200d}",
            "\u{200d}Alice",
            "Alice\u{200c}",
            "Alice \u{200c}Bob",
            "Al\u{200d}\u{200d}ice",
            "\u{fe0f}",
            "\u{fe0f}Alice",
            "Al\u{200d}\u{fe0f}ice",
        ] {
            assert!(check_line(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn nothing_hides_between_latin_letters() {
        for text in [
            "Al\u{200d}ice",
            "Stream\u{200c}line",
            "Zo\u{eb}\u{200d}s",
            "e\u{301}\u{200c}clair",
            "ế\u{200d}t",
            "A\u{fe0f}lice",
            "Zoë\u{fe0f}",
            "Alice.\u{fe0f}",
            "1\u{fe0f}\u{200d}2",
        ] {
            assert!(check_line(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn only_what_hides_is_taken_out_of_a_text() {
        for (text, shown) in [
            ("\u{202e}ecila\u{202c}", "ecila"),
            ("Al\u{200b}ice\u{2028}", "Alice"),
            ("\u{fe0f}Al\u{200d}ice\u{200c}", "Alice"),
            ("\u{200b}\u{2060}\u{200d}", ""),
            ("👩\u{200d}\u{202e}", "👩"),
            (
                "می\u{200c}خواهم 👩\u{200d}🚀",
                "می\u{200c}خواهم 👩\u{200d}🚀",
            ),
        ] {
            assert_eq!(without_hidden_characters(text), shown, "{text:?}");
        }
    }

    #[test]
    fn a_name_in_any_language_or_with_an_emoji_is_a_text() {
        for text in [
            "Zoë's Jingles & Co. (v2)",
            // Persian, with a joiner that keeps two letters apart.
            "می\u{200c}خواهم",
            "PDF\u{200c}ها",
            "ها\u{200c}2",
            // Hindi, with a joiner that shapes a letter.
            "क्\u{200d}ष",
            "ジングル・プレーヤー",
            "징글",
            "ג'ינגלים",
            "e\u{301}clair",
            "Jingles\u{a0}: intro",
            "🎵 Jingles",
            // An astronaut, a heart on fire and a keycap.
            "👩\u{200d}🚀",
            "❤\u{fe0f}\u{200d}🔥",
            "1\u{fe0f}\u{20e3}",
            "Jingles ©\u{fe0f} 2026",
            "👋🏽",
            "🇳🇱",
        ] {
            assert_eq!(check_line(text), Ok(()), "{text:?}");
        }
    }
}
