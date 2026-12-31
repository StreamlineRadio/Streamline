//! What the settings dialog of a plugin shows, from its manifest. The app draws the dialog and the
//! controls, and keeps the values.

use serde::Serialize;
use specta::Type;
use specta_typescript::Number;
use streamline_plugin_api::{Kind, Manifest, Setting, SettingKind};

use crate::names::Name;

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SettingsForm {
    /// The name of the plugin, by language.
    pub name: Name,
    /// It has no window with a gear, so the app has another place to open its settings from.
    pub is_headless: bool,
    pub settings: Vec<FormSetting>,
    /// Of the page that the plugin draws below its settings, in CSS pixels. It is null without one.
    pub page_height: Option<u32>,
}

/// A setting with a text by language for whatever the user reads.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct FormSetting {
    pub key: String,
    pub label: Name,
    /// All windows of the plugin have the same value.
    pub shared: bool,
    /// Whether the app draws a control for it. Otherwise it is for the page of the plugin.
    pub in_form: bool,
    #[serde(flatten)]
    pub kind: FormSettingKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum FormSettingKind {
    Switch {
        default: bool,
    },
    Number {
        #[specta(type = Number)]
        default: f64,
        #[specta(type = Number)]
        minimum: f64,
        #[specta(type = Number)]
        maximum: f64,
        #[specta(type = Number)]
        step: f64,
        unit: Option<Name>,
    },
    Choice {
        default: String,
        choices: Vec<FormChoice>,
    },
    Text {
        default: String,
        max_length: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct FormChoice {
    pub value: String,
    pub label: Name,
}

impl SettingsForm {
    /// `None` for a plugin that has nothing to set.
    pub(crate) fn new(manifest: &Manifest) -> Option<Self> {
        if manifest.settings.is_empty() && manifest.settings_page.is_none() {
            return None;
        }
        Some(SettingsForm {
            name: manifest.name.by_language().clone(),
            is_headless: manifest.kind == Kind::Headless,
            settings: manifest
                .settings
                .iter()
                .map(|setting| FormSetting::new(setting, manifest.shares(setting)))
                .collect(),
            page_height: manifest.settings_page.map(|page| page.height),
        })
    }
}

impl FormSetting {
    fn new(setting: &Setting, shared: bool) -> Self {
        FormSetting {
            key: setting.key.clone(),
            label: setting.label.by_language().clone(),
            shared,
            in_form: setting.in_form,
            kind: FormSettingKind::new(&setting.kind),
        }
    }
}

impl FormSettingKind {
    fn new(kind: &SettingKind) -> Self {
        match kind.clone() {
            SettingKind::Switch { default } => FormSettingKind::Switch { default },
            SettingKind::Number {
                default,
                minimum,
                maximum,
                step,
                unit,
            } => FormSettingKind::Number {
                default,
                minimum,
                maximum,
                step,
                unit: unit.map(|unit| unit.by_language().clone()),
            },
            SettingKind::Choice { default, choices } => FormSettingKind::Choice {
                default,
                choices: choices
                    .into_iter()
                    .map(|choice| FormChoice {
                        value: choice.value,
                        label: choice.label.by_language().clone(),
                    })
                    .collect(),
            },
            SettingKind::Text {
                default,
                max_length,
            } => FormSettingKind::Text {
                default,
                max_length,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn form(more: &str) -> Value {
        let manifest = format!(
            "id = \"com.alice.notes\"\nname = {{ en = \"Notes\", nl = \"Notities\" }}\n\
             version = \"1.0.0\"\nauthor = \"Alice\"\nhostApi = \"^1.0.0\"\n{more}"
        );
        json!(SettingsForm::new(&Manifest::parse(&manifest).unwrap()))
    }

    const WINDOW: &str =
        "kind = \"window\"\nui = { defaultSize = { width = 400, height = 300 } }\n";
    const HEADLESS: &str = "kind = \"headless\"\n";
    const TITLES: &str = "[[settings]]\nkey = \"titles\"\nlabel = \"Titles\"\ntype = \"switch\"\n\
                          default = true\n";

    #[test]
    fn a_plugin_with_nothing_to_set_has_no_form() {
        assert_eq!(form(WINDOW), Value::Null);
        assert_eq!(form(HEADLESS), Value::Null);
    }

    #[test]
    fn the_form_has_every_setting_in_the_order_of_the_manifest() {
        let settings = r#"
            [[settings]]
            key = "titles"
            label = { en = "Titles", nl = "Titels" }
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
            unit = { en = "seconds", nl = "seconden" }
            shared = true

            [[settings]]
            key = "color"
            label = "Color"
            type = "choice"
            default = "red"
            choices = [{ value = "red", label = { en = "Red", nl = "Rood" } }]
            form = false

            [[settings]]
            key = "greeting"
            label = "Greeting"
            type = "text"
            default = ""
            maxLength = 20

            [settingsPage]
            height = 160
        "#;

        assert_eq!(
            form(&format!("{WINDOW}{settings}")),
            json!({
                "name": {"en": "Notes", "nl": "Notities"},
                "isHeadless": false,
                "settings": [
                    {
                        "key": "titles", "label": {"en": "Titles", "nl": "Titels"},
                        "shared": false, "inForm": true, "kind": "switch", "default": true
                    },
                    {
                        "key": "fade", "label": {"en": "Fade"}, "shared": true, "inForm": true,
                        "kind": "number", "default": 3.0, "minimum": 0.0, "maximum": 10.0, "step": 0.5,
                        "unit": {"en": "seconds", "nl": "seconden"}
                    },
                    {
                        "key": "color", "label": {"en": "Color"}, "shared": false, "inForm": false,
                        "kind": "choice", "default": "red",
                        "choices": [{"value": "red", "label": {"en": "Red", "nl": "Rood"}}]
                    },
                    {
                        "key": "greeting", "label": {"en": "Greeting"}, "shared": false,
                        "inForm": true, "kind": "text", "default": "", "maxLength": 20
                    }
                ],
                "pageHeight": 160
            })
        );
    }

    #[test]
    fn the_settings_of_a_singleton_and_of_a_headless_plugin_are_shared() {
        let singleton = format!("singleton = true\n{WINDOW}{TITLES}");
        let headless = format!("{HEADLESS}{TITLES}");
        for (more, is_headless) in [(singleton, false), (headless, true)] {
            let form = form(&more);

            assert_eq!(form["settings"][0]["shared"], json!(true));
            assert_eq!(form["isHeadless"], json!(is_headless));
        }
    }

    #[test]
    fn a_page_alone_is_a_form_too() {
        let form = form(&format!("{HEADLESS}[settingsPage]\nheight = 200\n"));

        assert_eq!(form["settings"], json!([]));
        assert_eq!(form["pageHeight"], json!(200));
    }
}
