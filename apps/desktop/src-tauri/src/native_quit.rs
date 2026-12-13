//! The quit dialog the host shows itself when the webview can't show it. There is no webview to
//! run Paraglide here, so it reads the message files the UI compiles from, in the language of the
//! OS.

use std::collections::HashMap;
use std::sync::OnceLock;

use streamline_core::quit::{CANCEL_KEY, MESSAGE_KEY, QUIT_KEY, TITLE_KEY};
use tauri::{AppHandle, Runtime};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tokio::sync::oneshot;

const BASE_LOCALE: &str = "en";

/// The locales of `ui/project.inlang/settings.json`, each with its message file.
const MESSAGE_FILES: [(&str, &str); 2] = [
    ("en", include_str!("../../ui/messages/en.json")),
    ("nl", include_str!("../../ui/messages/nl.json")),
];

type Messages = HashMap<String, serde_json::Value>;

#[derive(Debug, PartialEq, Eq)]
struct Strings {
    title: String,
    message: String,
    quit: String,
    cancel: String,
}

/// Doesn't wait for the dialog: the answer comes through the receiver, true for Quit.
pub fn ask<R: Runtime>(app: &AppHandle<R>) -> oneshot::Receiver<bool> {
    let strings = strings_for(&sys_locale::get_locales().collect::<Vec<_>>());
    let (sender, receiver) = oneshot::channel();
    app.dialog()
        .message(strings.message)
        .title(strings.title)
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            strings.quit,
            strings.cancel,
        ))
        .show(move |quit| {
            let _ = sender.send(quit);
        });
    receiver
}

/// `preferred` is the user's languages, best first. The OS gives them (`sys-locale` reads
/// LANGUAGE, LC_ALL, LC_MESSAGES, then LANG on Linux), which is close to, but not always the
/// same as, the webview's `navigator.languages` that the UI's `preferredLanguage` strategy reads.
fn strings_for(preferred: &[String]) -> Strings {
    let messages = messages(pick_locale(preferred));
    let text = |key: &str| {
        messages[key]
            .as_str()
            .expect("the quit dialog's messages are plain text")
            .to_owned()
    };
    Strings {
        title: text(TITLE_KEY),
        message: text(MESSAGE_KEY),
        quit: text(QUIT_KEY),
        cancel: text(CANCEL_KEY),
    }
}

fn pick_locale(preferred: &[String]) -> &'static str {
    preferred
        .iter()
        .find_map(|tag| {
            let language = tag.split(['-', '_']).next()?.to_lowercase();
            MESSAGE_FILES
                .iter()
                .map(|(locale, _)| *locale)
                .find(|locale| *locale == language)
        })
        .unwrap_or(BASE_LOCALE)
}

fn messages(locale: &str) -> &'static Messages {
    static PARSED: OnceLock<HashMap<&'static str, Messages>> = OnceLock::new();
    &PARSED.get_or_init(|| {
        MESSAGE_FILES
            .iter()
            .map(|(locale, file)| {
                let parsed = serde_json::from_str(file).expect("the message files are JSON");
                (*locale, parsed)
            })
            .collect()
    })[locale]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn languages(tags: &[&str]) -> Vec<String> {
        tags.iter().map(|tag| (*tag).to_owned()).collect()
    }

    #[test]
    fn every_locale_resolves_every_key_the_dialog_uses() {
        for (locale, _) in MESSAGE_FILES {
            let strings = strings_for(&languages(&[locale]));

            for text in [
                &strings.title,
                &strings.message,
                &strings.quit,
                &strings.cancel,
            ] {
                assert!(!text.is_empty(), "{locale}");
                assert!(!text.contains('{'), "{locale}: {text}");
            }
        }
    }

    #[test]
    fn the_dialog_speaks_the_language_of_the_user() {
        assert_eq!(strings_for(&languages(&["en-US"])).quit, "Quit");
        assert_eq!(strings_for(&languages(&["nl-NL"])).quit, "Afsluiten");
        assert_ne!(
            strings_for(&languages(&["nl"])).message,
            strings_for(&languages(&["en"])).message
        );
    }

    #[test]
    fn the_first_language_the_app_has_wins() {
        assert_eq!(pick_locale(&languages(&["de-DE", "nl_BE", "en"])), "nl");
        assert_eq!(pick_locale(&languages(&["NL"])), "nl");
    }

    #[test]
    fn a_language_the_app_lacks_falls_back_to_english() {
        assert_eq!(pick_locale(&languages(&["de-DE", "fr"])), "en");
        assert_eq!(pick_locale(&[]), "en");
    }

    #[test]
    fn the_locales_are_the_ones_the_ui_compiles() {
        let settings: serde_json::Value =
            serde_json::from_str(include_str!("../../ui/project.inlang/settings.json")).unwrap();
        let mut compiled: Vec<&str> = settings["locales"]
            .as_array()
            .unwrap()
            .iter()
            .map(|locale| locale.as_str().unwrap())
            .collect();
        let mut here: Vec<&str> = MESSAGE_FILES.iter().map(|(locale, _)| *locale).collect();
        compiled.sort_unstable();
        here.sort_unstable();

        assert_eq!(here, compiled);
        assert_eq!(settings["baseLocale"], BASE_LOCALE);
    }
}
