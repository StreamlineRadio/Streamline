//! What the user chose for the settings in the manifest of the plugin, `streamline:host/settings`.

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::bindings::streamline::host::settings::{self as host, Setting};

/// The settings of this instance as they are now, as a struct with a field for each:
///
/// ```ignore
/// #[derive(Deserialize)]
/// #[serde(rename_all = "camelCase")]
/// struct Settings {
///     show_titles: bool,
///     fade_out: f64,
///     greeting: String,
/// }
///
/// let settings: Settings = settings::read().expect("the struct has what the manifest has");
/// ```
///
/// They always fit the manifest: what the user didn't choose has its default. So this only fails when
/// the struct doesn't fit the manifest. Read them again in
/// [`Module::settings_changed`](crate::Module::settings_changed).
pub fn read<T: DeserializeOwned>() -> serde_json::Result<T> {
    from_list(&host::list())
}

fn from_list<T: DeserializeOwned>(settings: &[Setting]) -> serde_json::Result<T> {
    let settings = settings
        .iter()
        .map(|Setting { key, value }| Ok((key.clone(), serde_json::from_str(value)?)))
        .collect::<serde_json::Result<Map<String, Value>>>()?;
    serde_json::from_value(Value::Object(settings))
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;

    fn setting(key: &str, value: &str) -> Setting {
        Setting {
            key: key.to_owned(),
            value: value.to_owned(),
        }
    }

    #[test]
    fn the_settings_become_a_struct() {
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Settings {
            show_titles: bool,
            fade_out: f64,
            greeting: String,
        }

        let settings: Settings = from_list(&[
            setting("showTitles", "true"),
            setting("fadeOut", "3"),
            setting("greeting", r#""Hello \"you\"""#),
            setting("later", "[1]"),
        ])
        .unwrap();

        let expected = Settings {
            show_titles: true,
            fade_out: 3.0,
            greeting: "Hello \"you\"".to_owned(),
        };
        assert_eq!(settings, expected);
    }

    #[test]
    fn a_struct_that_doesnt_fit_the_manifest_is_an_error() {
        #[derive(Debug, Deserialize)]
        struct Settings {
            #[expect(dead_code)]
            volume: bool,
        }

        assert!(from_list::<Settings>(&[]).is_err());
        assert!(from_list::<Settings>(&[setting("volume", "1")]).is_err());
    }
}
