//! The first-run layout is made here, before the webview exists, so the window opens with it.
//! Its name comes from the message files the UI compiles from, in the language of the OS. Its
//! windows get no name as their title: the UI shows the name of each module in its own language.
//! The Deck's title is its letter, which saving the layout gives it.

use crate::ui_messages;

const LAYOUT_NAME_KEY: &str = "first_run_layout_name";

/// `preferred` is the user's languages, best first.
pub fn layout_name(preferred: &[String]) -> String {
    ui_messages::text(preferred, LAYOUT_NAME_KEY)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_messages::MESSAGE_FILES;

    fn languages(tags: &[&str]) -> Vec<String> {
        tags.iter().map(|tag| (*tag).to_owned()).collect()
    }

    #[test]
    fn every_locale_has_a_name_for_the_layout() {
        for (locale, _) in MESSAGE_FILES {
            let name = layout_name(&languages(&[locale]));

            assert!(!name.is_empty(), "{locale}");
            assert!(!name.contains('{'), "{locale}: {name}");
        }
    }

    #[test]
    fn the_layout_is_named_in_the_language_of_the_user() {
        assert_eq!(layout_name(&languages(&["en-US"])), "Default");
        assert_eq!(layout_name(&languages(&["nl-NL"])), "Standaard");
    }
}
