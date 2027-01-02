//! The language of the app, which the webviews and the logic of modules get from here, and the text
//! the host puts on screen itself, where there is no webview to run Paraglide: its own dialogs and
//! the name of the first-run layout. It reads the message files the UI compiles from.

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
    static LANGUAGE: LazyLock<&str> = LazyLock::new(language_of_the_os);
    *LANGUAGE
}

#[cfg(not(target_os = "linux"))]
fn language_of_the_os() -> &'static str {
    pick_locale(sys_locale::get_locales())
}

#[cfg(target_os = "linux")]
fn language_of_the_os() -> &'static str {
    let [language, lc_all, lc_messages, lang] = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"]
        .map(|variable| std::env::var(variable).unwrap_or_default());
    language_on_linux(&language, &lc_all, &lc_messages, &lang)
}

/// The first of the last three that is set is the locale of the messages, also when the app doesn't
/// have its language. LANGUAGE goes before it, but as with gettext not when there is no locale.
#[cfg(target_os = "linux")]
fn language_on_linux(language: &str, lc_all: &str, lc_messages: &str, lang: &str) -> &'static str {
    let locale = [lc_all, lc_messages, lang]
        .into_iter()
        .find(|locale| !locale.is_empty())
        .unwrap_or("C");
    if let Some("C" | "POSIX") = locale.split('.').next() {
        return BASE_LOCALE;
    }
    pick_locale(language.split(':').chain([locale]))
}

/// Has the pages in a webview in that language too. The shell and every built-in module have a
/// Paraglide of their own, and their `preferredLanguage` strategy reads `navigator.languages`. Left
/// alone, that isn't always what the OS says here: WebKitGTK goes by LC_CTYPE.
pub fn language_script() -> String {
    let languages = serde_json::json!([language()]);
    format!("Object.defineProperty(navigator, 'languages', {{ value: {languages} }});")
}

/// The text under `key` in `language`, one of those in `MESSAGE_FILES`. Panics on a key the message
/// files lack, or whose message has parameters: the tests of the callers see to that.
pub fn text(language: &str, key: &str) -> String {
    messages(language)[key]
        .as_str()
        .expect("the host's messages are plain text")
        .to_owned()
}

/// The title of a window, as the webview has it in `window-title.ts`: the name of its module,
/// followed by its own title when it has one.
pub fn window_title(language: &str, name: &str, title: &str) -> String {
    if title.is_empty() {
        return name.to_owned();
    }
    text(language, "window_title")
        .replace("{name}", name)
        .replace("{title}", title)
}

/// The first of the `preferred` languages that the app has. They can be tags of the web, such as
/// `nl-NL`, and locales of Linux, such as `nl_NL.UTF-8`.
fn pick_locale(preferred: impl IntoIterator<Item = impl AsRef<str>>) -> &'static str {
    preferred
        .into_iter()
        .find_map(|tag| {
            let language = tag.as_ref().split(['-', '_', '.', '@']).next()?;
            let language = language.to_lowercase();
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

    #[test]
    fn the_first_language_the_app_has_wins() {
        assert_eq!(pick_locale(["de-DE", "nl_BE", "en"]), "nl");
        assert_eq!(pick_locale(["NL"]), "nl");
        assert_eq!(pick_locale(["nl.UTF-8"]), "nl");
        assert_eq!(pick_locale(["nl@euro"]), "nl");
    }

    #[test]
    fn a_language_the_app_lacks_falls_back_to_english() {
        assert_eq!(pick_locale(["de-DE", "fr"]), "en");
        assert_eq!(pick_locale([""; 0]), "en");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn on_linux_one_locale_counts_and_language_goes_before_it() {
        let dutch = "nl_NL.UTF-8";
        let english = "en_US.UTF-8";
        let german = "de_DE.UTF-8";

        // LANGUAGE, LC_ALL, LC_MESSAGES and LANG.
        for (variables, language) in [
            (["", "", "", dutch], "nl"),
            (["", "", dutch, english], "nl"),
            (["", english, dutch, dutch], "en"),
            // The language of the messages, with the formats of another.
            (["", "", "C.UTF-8", dutch], "en"),
            (["", "", "POSIX", dutch], "en"),
            // One that the app lacks still goes before the others.
            (["", german, "", dutch], "en"),
            (["", "", german, dutch], "en"),
            (["nl:en", "", "", english], "nl"),
            (["en", dutch, "", ""], "en"),
            (["de:nl", "", "", english], "nl"),
            (["de", "", "", dutch], "nl"),
            // Without a locale LANGUAGE doesn't count.
            (["nl:en", "C", "", dutch], "en"),
            (["nl:en", "C.UTF-8", "", ""], "en"),
            (["nl:en", "", "", "POSIX"], "en"),
            (["nl", "", "", ""], "en"),
            (["", "", "", ""], "en"),
        ] {
            let [list, lc_all, lc_messages, lang] = variables;
            let picked = language_on_linux(list, lc_all, lc_messages, lang);
            assert_eq!(picked, language, "{variables:?}");
        }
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
