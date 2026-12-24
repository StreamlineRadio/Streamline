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
    /// The text for a language such as `nl`, or the English one when the module has none for it.
    pub fn in_language(&self, language: &str) -> &str {
        self.by_language
            .get(language)
            .unwrap_or(&self.by_language[FALLBACK_LANGUAGE])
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

/// Whether the text fits on one line of the app, which has no place for more.
pub(crate) fn check_line(text: &str) -> Result<(), String> {
    let is_line = !text.trim().is_empty()
        && text.chars().count() <= MAX_LINE_LENGTH
        && !text.contains(char::is_control);
    is_line.then_some(()).ok_or_else(|| {
        format!(
            "{text:?} is not a text the app can show: one line of 1 to {MAX_LINE_LENGTH} characters"
        )
    })
}

/// A language of two or three letters, with a region or a script after it if it needs one.
fn is_language(tag: &str) -> bool {
    let mut parts = tag.split('-');
    let language = parts.next().unwrap_or_default();
    (2..=3).contains(&language.len())
        && language.chars().all(|letter| letter.is_ascii_lowercase())
        && parts.all(|part| {
            !part.is_empty() && part.chars().all(|letter| letter.is_ascii_alphanumeric())
        })
}
