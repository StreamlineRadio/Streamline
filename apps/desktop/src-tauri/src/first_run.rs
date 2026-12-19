//! The first-run layout is made here, before the webview exists, so the window opens with it.
//! Its words come from the message files the UI compiles from, in the language of the OS.

use streamline_core::layouts::FirstRunTexts;

use crate::ui_messages;

const LAYOUT_NAME_KEY: &str = "first_run_layout_name";
const DECK_KEY: &str = "module_deck";
const LIBRARY_KEY: &str = "module_library";
const LOCAL_OUTPUT_KEY: &str = "module_local_output";
const ENCODERS_KEY: &str = "module_encoders";

/// `preferred` is the user's languages, best first.
pub fn texts(preferred: &[String]) -> FirstRunTexts {
    let text = |key: &str| ui_messages::text(preferred, key);
    FirstRunTexts {
        layout_name: text(LAYOUT_NAME_KEY),
        deck: text(DECK_KEY),
        library: text(LIBRARY_KEY),
        local_output: text(LOCAL_OUTPUT_KEY),
        encoders: text(ENCODERS_KEY),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_messages::MESSAGE_FILES;

    fn languages(tags: &[&str]) -> Vec<String> {
        tags.iter().map(|tag| (*tag).to_owned()).collect()
    }

    #[test]
    fn every_locale_has_every_word_of_the_layout() {
        for (locale, _) in MESSAGE_FILES {
            let texts = texts(&languages(&[locale]));

            for text in [
                &texts.layout_name,
                &texts.deck,
                &texts.library,
                &texts.local_output,
                &texts.encoders,
            ] {
                assert!(!text.is_empty(), "{locale}");
                assert!(!text.contains('{'), "{locale}: {text}");
            }
        }
    }

    #[test]
    fn the_layout_speaks_the_language_of_the_user() {
        let english = texts(&languages(&["en-US"]));
        let dutch = texts(&languages(&["nl-NL"]));

        assert_eq!(english.layout_name, "Default");
        assert_eq!(english.local_output, "Local Output");
        assert_eq!(dutch.layout_name, "Standaard");
        assert_eq!(dutch.local_output, "Lokale uitvoer");
        assert_eq!(dutch.library, "Bibliotheek");
    }
}
