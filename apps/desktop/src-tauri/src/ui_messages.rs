//! The language of the app, which the webviews and the logic of modules get from here, and the text
//! the host puts on screen itself, where there is no webview to run Paraglide: the quit dialog and
//! the name of the first-run layout. It reads the message files the UI compiles from, in the
//! language of the OS.

use std::collections::HashMap;
use std::sync::{LazyLock, OnceLock};

const BASE_LOCALE: &str = "en";

/// The locales of `ui/project.inlang/settings.json`, each with its message file.
pub const MESSAGE_FILES: [(&str, &str); 2] = [
    ("en", include_str!("../../ui/messages/en.json")),
    ("nl", include_str!("../../ui/messages/nl.json")),
];

type Messages = HashMap<String, serde_json::Value>;

/// The language of the app, such as `nl`: the first one of the OS that the app has. It stays the
/// same until the app quits, whatever happens to that of the OS.
pub fn language() -> &'static str {
    static LANGUAGE: LazyLock<&str> =
        LazyLock::new(|| pick_locale(&sys_locale::get_locales().collect::<Vec<_>>()));
    *LANGUAGE
}

/// Has the pages in a webview in that language too. The shell and every built-in module have a
/// Paraglide of their own, and their `preferredLanguage` strategy reads `navigator.languages`. Left
/// alone, that isn't always what the OS says here: WebKitGTK doesn't know LANGUAGE.
pub fn language_script() -> String {
    let languages = serde_json::json!([language()]);
    format!("Object.defineProperty(navigator, 'languages', {{ value: {languages} }});")
}

/// The text under `key`, in the first of the `preferred` languages the app has. The OS gives
/// them, best first (`sys-locale` reads LANGUAGE, LC_ALL, LC_MESSAGES, then LANG on Linux). Panics
/// on a key the message files lack, or whose message has parameters: the tests of the callers see
/// to that.
pub fn text(preferred: &[String], key: &str) -> String {
    messages(pick_locale(preferred))[key]
        .as_str()
        .expect("the host's messages are plain text")
        .to_owned()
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
