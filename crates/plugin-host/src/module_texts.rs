//! The language of the app, and the texts that a module has in it, `streamline:host/language`.
//!
//! They come from the message files of its page, by the same rules: `module-page/texts.ts` of the UI
//! has them for `hostApi.text`.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;
use streamline_plugin_api::ModuleId;
use wasmtime::component::Linker;

use crate::UiFiles;
use crate::logic::InstanceState;
use crate::one_line::one_line;

const LANGUAGE: &str = "streamline:host/language@1.0.0";
const ENGLISH: &str = "en";
const LARGEST_FILE: u64 = 1 << 20;

/// What a module says, in the language of the app and in English for what that doesn't have.
pub(crate) struct ModuleTexts {
    language: String,
    by_key: HashMap<String, String>,
}

impl Default for ModuleTexts {
    fn default() -> Self {
        ModuleTexts {
            language: ENGLISH.to_owned(),
            by_key: HashMap::new(),
        }
    }
}

impl ModuleTexts {
    /// Reads the message files. One that can't be used counts as one that isn't there, so it never
    /// keeps the module from loading. This is work for a background thread.
    pub fn read(module: &ModuleId, ui_files: &UiFiles, language: &str) -> Self {
        let languages = ui_files.message_languages();
        if !languages.is_empty() && !languages.contains(&ENGLISH) {
            tracing::warn!(%module, "ui/messages/en.json is missing, for what the other languages don't have");
        }
        let load = |language: &str| {
            let name = format!("messages/{language}.json");
            read_file(ui_files, &name).unwrap_or_else(|problem| {
                tracing::warn!(%module, "ui/{name} can't be used: {problem}");
                HashMap::new()
            })
        };
        let mut by_key = load(ENGLISH);
        if language != ENGLISH {
            by_key.extend(load(language));
        }
        ModuleTexts {
            language: language.to_owned(),
            by_key,
        }
    }
}

/// The texts in a file, by their key. Anything else in it is left out, and so is an empty text: some
/// tools for translators write that for one that has no translation yet.
fn read_file(ui_files: &UiFiles, name: &str) -> Result<HashMap<String, String>, String> {
    if ui_files.size(name).is_some_and(|size| size > LARGEST_FILE) {
        return Err("it is larger than 1 MiB".to_owned());
    }
    let Some(bytes) = ui_files.read(name).map_err(one_line)? else {
        return Ok(HashMap::new());
    };
    // Some editors put a byte order mark in front, which the webview leaves out as well.
    let json = String::from_utf8_lossy(&bytes);
    let json = json.strip_prefix('\u{feff}').unwrap_or(&json);
    let messages: HashMap<String, Value> = serde_json::from_str(json).map_err(one_line)?;
    let texts = messages.into_iter().filter_map(|(key, text)| match text {
        Value::String(text) if !text.is_empty() => Some((key, text)),
        _ => None,
    });
    Ok(texts.collect())
}

pub(crate) fn link(
    linker: &mut Linker<InstanceState>,
    texts: Arc<ModuleTexts>,
) -> wasmtime::Result<()> {
    let mut host = linker.instance(LANGUAGE)?;
    let language = texts.language.clone();
    host.func_wrap("current", move |_, ()| Ok((language.clone(),)))?;
    host.func_wrap("text", move |_, (key,): (String,)| {
        Ok((texts.by_key.get(&key).cloned(),))
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::test_package::*;
    use crate::{Package, UnpackCache};

    /// The texts of a module with these files in `ui/messages/`, in Dutch.
    fn in_dutch(files: &[(&str, &str)]) -> ModuleTexts {
        read("nl", files)
    }

    fn read(language: &str, files: &[(&str, &str)]) -> ModuleTexts {
        let mut entries = headless_module();
        for (name, content) in files {
            entries.push(file(format!("ui/messages/{name}"), content));
        }
        let directory = tempfile::tempdir().unwrap();
        let package = Package::from_bytes(package(&entries)).unwrap();
        let folder = UnpackCache::new(directory.path()).unpack(&package).unwrap();
        ModuleTexts::read(&package.manifest().id, &package.ui_files(&folder), language)
    }

    fn text<'a>(texts: &'a ModuleTexts, key: &str) -> Option<&'a str> {
        texts.by_key.get(key).map(String::as_str)
    }

    const EN: (&str, &str) = ("en.json", r#"{ "play": "Play", "about": "About" }"#);
    const NL: (&str, &str) = ("nl.json", r#"{ "play": "Afspelen" }"#);

    #[test]
    fn they_are_in_the_language_of_the_app_and_else_in_english() {
        let dutch = in_dutch(&[EN, NL]);
        assert_eq!(text(&dutch, "play"), Some("Afspelen"));
        assert_eq!(text(&dutch, "about"), Some("About"));
        assert_eq!(text(&dutch, "stop"), None);

        let english = read("en", &[EN, NL]);
        assert_eq!(text(&english, "play"), Some("Play"));
    }

    /// The same as for the names and settings in the manifest.
    #[test]
    fn only_the_exact_language_counts() {
        let files = [EN, NL, ("pt-BR.json", r#"{ "play": "Tocar" }"#)];

        for (language, play) in [("nl-BE", "Play"), ("pt", "Play"), ("pt-BR", "Tocar")] {
            let texts = read(language, &files);
            assert_eq!(text(&texts, "play"), Some(play), "{language}");
            assert_eq!(texts.language, language);
        }
    }

    #[test]
    fn a_file_that_cant_be_used_counts_as_missing() {
        let too_long = json!({ "play": "x".repeat(LARGEST_FILE as usize) }).to_string();

        for broken in [r#"{ "play": "#, r#"["Afspelen"]"#, "null", "", &too_long] {
            let dutch = in_dutch(&[EN, ("nl.json", broken)]);
            assert_eq!(text(&dutch, "play"), Some("Play"), "{broken:.20}");

            let dutch = in_dutch(&[NL, ("en.json", broken)]);
            assert_eq!(text(&dutch, "play"), Some("Afspelen"), "{broken:.20}");
            assert_eq!(text(&dutch, "about"), None, "{broken:.20}");
        }
    }

    #[test]
    fn what_isnt_a_text_and_an_empty_text_count_as_missing() {
        let dutch = r#"{ "play": { "nested": "Afspelen" }, "about": "", "stop": "Stoppen" }"#;
        let texts = in_dutch(&[EN, ("nl.json", dutch)]);

        assert_eq!(text(&texts, "play"), Some("Play"));
        assert_eq!(text(&texts, "about"), Some("About"));
        assert_eq!(text(&texts, "stop"), Some("Stoppen"));
    }

    #[test]
    fn a_byte_order_mark_is_no_part_of_the_file() {
        let texts = in_dutch(&[EN, ("nl.json", "\u{feff}{ \"play\": \"Afspelen\" }")]);

        assert_eq!(text(&texts, "play"), Some("Afspelen"));
    }
}
