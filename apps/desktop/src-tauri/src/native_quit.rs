//! The quit dialog the host shows itself when the webview can't show it. There is no webview to
//! run Paraglide here, so it reads the message files the UI compiles from.

use streamline_core::quit::{CANCEL_KEY, MESSAGE_KEY, QUIT_KEY, TITLE_KEY};
use tauri::{AppHandle, Runtime};
use tokio::sync::oneshot;

use crate::system_message::{self, Strings};
use crate::ui_messages;

/// Doesn't wait for the message: the answer comes through the receiver, true for Quit. Only a press
/// of Quit gives it, and Enter, Escape and closing the message all mean Cancel.
pub fn ask<R: Runtime>(app: &AppHandle<R>) -> oneshot::Receiver<bool> {
    let strings = strings_for(&sys_locale::get_locales().collect::<Vec<_>>());
    system_message::show(app, None, strings)
}

/// `preferred` is the user's languages, best first.
fn strings_for(preferred: &[String]) -> Strings {
    let text = |key: &str| ui_messages::text(preferred, key);
    Strings {
        title: text(TITLE_KEY),
        message: text(MESSAGE_KEY),
        yes: text(QUIT_KEY),
        no: text(CANCEL_KEY),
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
    fn every_locale_resolves_every_key_the_dialog_uses() {
        for (locale, _) in MESSAGE_FILES {
            let strings = strings_for(&languages(&[locale]));

            for text in [&strings.title, &strings.message, &strings.yes, &strings.no] {
                assert!(!text.is_empty(), "{locale}");
                assert!(!text.contains('{'), "{locale}: {text}");
            }
        }
    }

    #[test]
    fn only_the_quit_button_is_the_yes_of_the_message() {
        let strings = strings_for(&languages(&["en"]));

        assert_eq!([strings.no, strings.yes], ["Cancel", "Quit"]);
    }

    #[test]
    fn the_dialog_speaks_the_language_of_the_user() {
        assert_eq!(strings_for(&languages(&["en-US"])).yes, "Quit");
        assert_eq!(strings_for(&languages(&["nl-NL"])).yes, "Afsluiten");
        assert_ne!(
            strings_for(&languages(&["nl"])).message,
            strings_for(&languages(&["en"])).message
        );
    }
}
