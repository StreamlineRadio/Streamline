//! What a module knows of itself: its instance and the settings from its manifest,
//! `streamline:host/instance` and `streamline:host/settings`.

use std::sync::Arc;

use serde_json::{Map, Value};
use streamline_plugin_api::{Manifest, Setting};
use wasmtime::component::Linker;

use crate::host_api::streamline::host::settings::Setting as SettingInWit;
use crate::logic::InstanceState;

const INSTANCE: &str = "streamline:host/instance@1.0.0";
const SETTINGS: &str = "streamline:host/settings@1.0.0";
pub(crate) const SETTINGS_LISTENER: &str = "streamline:host/settings-listener@1.0.0";

pub(crate) fn link(linker: &mut Linker<InstanceState>) -> wasmtime::Result<()> {
    linker.instance(INSTANCE)?.func_wrap("id", |store, ()| {
        Ok((store.data().instance_id().to_owned(),))
    })?;
    linker.instance(SETTINGS)?.func_wrap("list", |store, ()| {
        let settings = Arc::clone(&store.data().settings.borrow());
        let settings: Vec<_> = settings
            .iter()
            .map(|(key, value)| SettingInWit {
                key: key.clone(),
                value: value.clone(),
            })
            .collect();
        Ok((settings,))
    })
}

/// The settings of an instance with their values as JSON texts, in the order of the manifest.
pub(crate) type SettingValues = Arc<[(String, String)]>;

/// The settings in the manifest of a module.
pub(crate) struct ModuleSettings(Vec<DeclaredSetting>);

struct DeclaredSetting {
    setting: Setting,
    is_shared: bool,
}

impl ModuleSettings {
    pub(crate) fn new(manifest: &Manifest) -> Self {
        let settings = manifest.settings.iter().map(|setting| DeclaredSetting {
            is_shared: manifest.shares(setting),
            setting: setting.clone(),
        });
        ModuleSettings(settings.collect())
    }

    /// The values that count for an instance: that of its window, else that of its module, else the
    /// default in the manifest. `of_window` and `of_module` are the JSON objects that the app keeps. A
    /// value that the setting doesn't take, such as one from before an update of the module, counts
    /// as none.
    pub(crate) fn values(&self, of_window: Option<&str>, of_module: Option<&str>) -> SettingValues {
        if self.0.is_empty() {
            return SettingValues::default();
        }
        let (of_window, of_module) = (saved(of_window), saved(of_module));
        self.0
            .iter()
            .map(|DeclaredSetting { setting, is_shared }| {
                let own = of_window.get(&setting.key).filter(|_| !is_shared);
                let chosen = [own, of_module.get(&setting.key)]
                    .into_iter()
                    .flatten()
                    .find(|value| setting.kind.takes(value));
                let value = match chosen {
                    Some(value) => json_text(value),
                    None => json_text(&setting.kind.default_value()),
                };
                (setting.key.clone(), value)
            })
            .collect()
    }
}

fn saved(settings_json: Option<&str>) -> Map<String, Value> {
    settings_json
        .and_then(|settings_json| serde_json::from_str(settings_json).ok())
        .unwrap_or_default()
}

/// A whole number is written as one, so a module can read it as one. 9.0 becomes 9.
fn json_text(value: &Value) -> String {
    match value.as_f64() {
        Some(number) if number.fract() == 0.0 => format!("{number:.0}"),
        _ => value.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(more: &str) -> ModuleSettings {
        let manifest = format!(
            r#"
            id = "com.alice.notes"
            name = "Notes"
            version = "1.0.0"
            author = "Alice"
            hostApi = "^1.0.0"
            kind = "window"
            ui = {{ defaultSize = {{ width = 400, height = 300 }} }}
            {more}
            "#
        );
        ModuleSettings::new(&Manifest::parse(&manifest).unwrap())
    }

    fn values(settings: &ModuleSettings, window: &str, module: &str) -> Vec<String> {
        let values = settings.values(Some(window), Some(module));
        values.iter().map(|(_, value)| value.clone()).collect()
    }

    const ALL_KINDS: &str = r#"
        [[settings]]
        key = "titles"
        label = "Titles"
        type = "switch"
        default = true

        [[settings]]
        key = "fade"
        label = "Fade"
        type = "number"
        default = 3
        minimum = 0
        maximum = 10
        step = 0.5

        [[settings]]
        key = "color"
        label = "Color"
        type = "choice"
        default = "red"
        choices = [{ value = "red", label = "Red" }, { value = "blue", label = "Blue" }]

        [[settings]]
        key = "greeting"
        label = "Greeting"
        type = "text"
        default = "Hello"
        maxLength = 8
    "#;

    #[test]
    fn every_setting_has_its_default_until_the_user_chooses() {
        let settings = settings(ALL_KINDS);
        let values = settings.values(None, None);

        let expected = [
            ("titles", "true"),
            ("fade", "3"),
            ("color", r#""red""#),
            ("greeting", r#""Hello""#),
        ];
        let expected = expected.map(|(key, value)| (key.to_owned(), value.to_owned()));
        assert_eq!(values.as_ref(), expected);
    }

    #[test]
    fn the_window_goes_before_the_module() {
        let settings = settings(ALL_KINDS);

        assert_eq!(
            values(
                &settings,
                r#"{ "fade": 4.5, "other": 1 }"#,
                r#"{ "titles": false, "fade": 1, "greeting": "Hé \"jij\"" }"#
            ),
            ["false", "4.5", r#""red""#, r#""Hé \"jij\"""#]
        );
    }

    #[test]
    fn a_shared_setting_has_no_value_of_the_window() {
        let shared = ALL_KINDS.replace("type = \"switch\"", "type = \"switch\"\nshared = true");
        let settings = settings(&shared);

        let window = r#"{ "titles": false, "fade": 1 }"#;
        assert_eq!(values(&settings, window, "{}")[..2], ["true", "1"]);
        assert_eq!(values(&settings, "{}", window)[..2], ["false", "1"]);
    }

    #[test]
    fn a_value_that_doesnt_fit_counts_as_none() {
        let settings = settings(ALL_KINDS);

        for wrong in [
            "not JSON",
            "[]",
            r#"{ "titles": 1, "fade": 4.2, "color": "green", "greeting": "much too long" }"#,
            r#"{ "titles": null, "fade": 11, "color": true, "greeting": "a\nb" }"#,
            r#"{ "titles": "true", "fade": "3", "color": null, "greeting": 5 }"#,
        ] {
            assert_eq!(
                values(&settings, wrong, r#"{ "fade": 2.0 }"#),
                ["true", "2", r#""red""#, r#""Hello""#],
                "{wrong}"
            );
        }
    }
}
