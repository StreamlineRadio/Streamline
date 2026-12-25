//! `manifest.toml`: what a module says about itself, and what the host refuses it for.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::hash::Hash;
use std::ops::RangeInclusive;
use std::str::FromStr;

use semver::{Version, VersionReq};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer};
use url::Url;

use crate::text::check_line;
use crate::{Access, HOST_API_VERSION, InterfaceId, ModuleId, Text};

/// The most a manifest may hold. Who reads one from a package has to stop there too.
pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;

/// Of the message of a [`ManifestError`]. It quotes what it refuses, which may be most of the
/// manifest.
const MAX_MESSAGE_LENGTH: usize = 500;

const MAX_VERSION_LENGTH: usize = 100;
const MAX_KEY_LENGTH: usize = 100;

/// From the size below which the window manager doesn't let a window shrink.
const WINDOW_WIDTH: RangeInclusive<u32> = 200..=10_000;
const WINDOW_HEIGHT: RangeInclusive<u32> = 150..=10_000;

/// The manifest of a module. Everything in it has been checked, except for the publisher of a
/// [reserved id](ModuleId::is_reserved) and whether there is an interface with each name.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    pub id: ModuleId,
    pub name: Text,
    #[serde(deserialize_with = "version")]
    pub version: Version,
    #[serde(deserialize_with = "line")]
    pub author: String,
    #[serde(default, deserialize_with = "web_address")]
    pub homepage: Option<Url>,
    /// The versions of the host API it works with. The one of this host is among them, and the
    /// next major version is not.
    #[serde(deserialize_with = "version_range")]
    pub host_api: VersionReq,
    pub kind: Kind,
    /// Whether all windows of the module share one state and one set of settings, which then
    /// belong to the app and not to a layout. There may still be several windows.
    #[serde(default)]
    pub singleton: bool,
    /// The window of a window module. A headless module has none.
    pub ui: Option<WindowUi>,
    /// The interfaces it has for other modules.
    #[serde(default)]
    pub implements: Vec<InterfaceId>,
    /// The interfaces of other modules it uses.
    #[serde(default)]
    pub requires: Vec<Requirement>,
    /// The settings that the app shows for it, in this order.
    #[serde(default)]
    pub settings: Vec<Setting>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    /// It has windows in the layout.
    Window,
    /// It has no window and runs in the background.
    Headless,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WindowUi {
    /// The size of a new window.
    pub default_size: Size,
    /// The size a window can't get smaller than.
    #[serde(default = "smallest_window")]
    pub minimum_size: Size,
    /// Whether a window can leave the main window and become one of the desktop.
    #[serde(default = "yes")]
    pub popout: bool,
}

/// In CSS pixels, with the frame and the title bar that the app draws around the module.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Requirement {
    pub interface: InterfaceId,
    pub access: Access,
}

/// A setting that the app shows in the settings dialog of the module and keeps for it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setting {
    /// The name the module reads the value by.
    #[serde(deserialize_with = "setting_key")]
    pub key: String,
    pub label: Text,
    #[serde(rename = "type")]
    pub setting_type: SettingType,
    /// The value until the user chooses another.
    pub default: bool,
    /// See [`Manifest::shares`].
    shared: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SettingType {
    /// On or off.
    Switch,
}

/// Why a manifest is refused, in words for the author of the module.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ManifestError {
    #[error("the manifest is {0} bytes, and {MAX_MANIFEST_BYTES} is the most it may be")]
    TooLarge(usize),
    /// The module may be fine, but not for this version of Streamline.
    #[error(
        "the module needs host API {needed}, and this version of Streamline has {HOST_API_VERSION}"
    )]
    HostApi { needed: VersionReq },
    #[error("{0}")]
    Invalid(String),
}

impl Manifest {
    /// Reads the text of a `manifest.toml` and checks it.
    pub fn parse(text: &str) -> Result<Manifest, ManifestError> {
        if text.len() > MAX_MANIFEST_BYTES {
            return Err(ManifestError::TooLarge(text.len()));
        }
        // On its own and first: a manifest for a later host API may have fields that this one
        // doesn't know, and then the version is what is wrong.
        let NeededHostApi { host_api } = read(text)?;
        if !host_api.matches(&HOST_API_VERSION) {
            return Err(ManifestError::HostApi { needed: host_api });
        }
        // No author can have tried the next major version yet, and it may take things away.
        let next_major = Version::new(HOST_API_VERSION.major + 1, 0, 0);
        if host_api.matches(&next_major) {
            return Err(invalid(format!(
                "`hostApi` is \"{host_api}\", which goes on to host API {next_major}, and that one \
                 may break the module: write a range such as \"^{HOST_API_VERSION}\""
            )));
        }
        let manifest: Manifest = read(text)?;
        manifest.check().map_err(invalid)?;
        Ok(manifest)
    }

    /// Whether a setting has one value for all windows of the module. Otherwise the user can
    /// give a window a value of its own, and the module a default for the others.
    ///
    /// The settings of a singleton and of a headless module are shared unless the setting says
    /// otherwise, and those of any other module are not.
    pub fn shares(&self, setting: &Setting) -> bool {
        setting
            .shared
            .unwrap_or(self.singleton || self.kind == Kind::Headless)
    }

    /// What the fields can't tell on their own.
    fn check(&self) -> Result<(), String> {
        check_unique("implements", &self.implements)?;
        check_unique(
            "requires",
            self.requires
                .iter()
                .map(|requirement| &requirement.interface),
        )?;
        check_one_name_in_wit("implements", &self.implements)?;
        check_one_name_in_wit(
            "requires",
            self.requires
                .iter()
                .map(|requirement| &requirement.interface),
        )?;
        check_unique("settings", self.settings.iter().map(|setting| &setting.key))?;
        match (self.kind, &self.ui) {
            (Kind::Window, Some(ui)) => ui.check(),
            (Kind::Window, None) => {
                Err("`ui` is missing: a window module needs one with a `defaultSize`".to_owned())
            }
            (Kind::Headless, Some(_)) => {
                Err("`ui` is for the window of a module, and a headless module has none".to_owned())
            }
            (Kind::Headless, None) => self.check_headless(),
        }
    }

    fn check_headless(&self) -> Result<(), String> {
        if self.singleton {
            return Err(
                "`singleton` is for the windows of a module, and a headless module has none"
                    .to_owned(),
            );
        }
        match self.settings.iter().find(|setting| !self.shares(setting)) {
            Some(setting) => Err(format!(
                "the setting {} has `shared = false`, which is for the windows of a module, and a \
                 headless module has none",
                setting.key
            )),
            None => Ok(()),
        }
    }
}

impl WindowUi {
    fn check(&self) -> Result<(), String> {
        for (field, size) in [
            ("ui.defaultSize", self.default_size),
            ("ui.minimumSize", self.minimum_size),
        ] {
            if !WINDOW_WIDTH.contains(&size.width) || !WINDOW_HEIGHT.contains(&size.height) {
                return Err(format!(
                    "`{field}` is {size}, and a window is from {} x {} to {} x {}",
                    WINDOW_WIDTH.start(),
                    WINDOW_HEIGHT.start(),
                    WINDOW_WIDTH.end(),
                    WINDOW_HEIGHT.end()
                ));
            }
        }
        if self.default_size.width < self.minimum_size.width
            || self.default_size.height < self.minimum_size.height
        {
            return Err(format!(
                "`ui.defaultSize` is {}, smaller than `ui.minimumSize`, which is {}",
                self.default_size, self.minimum_size
            ));
        }
        Ok(())
    }
}

impl fmt::Display for Size {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} x {}", self.width, self.height)
    }
}

#[derive(Deserialize)]
struct NeededHostApi {
    #[serde(rename = "hostApi", deserialize_with = "version_range")]
    host_api: VersionReq,
}

/// Reads the text, or says on which line and in which field it goes wrong.
fn read<'a, T: Deserialize<'a>>(text: &'a str) -> Result<T, ManifestError> {
    toml::from_str(text).map_err(|mut err| {
        // The empty place at the start is what a missing field gets when it belongs outside the
        // tables, so it says nothing.
        let line = err.span().filter(|span| *span != (0..0)).map(|span| {
            let before = &text.as_bytes()[..span.start.min(text.len())];
            before.iter().filter(|byte| **byte == b'\n').count() + 1
        });
        // Without its input the error ends with the path of the field, not with the line itself.
        err.set_input(None);
        let shown = err.to_string();
        let shown = shown.trim_end();
        let (message, field) = match shown.rsplit_once("\nin ") {
            Some((message, field)) => (message, Some(field)),
            None => (shown, None),
        };
        let place = match (line, field) {
            (Some(line), Some(field)) => format!("line {line}, {field}: "),
            (Some(line), None) => format!("line {line}: "),
            (None, _) => String::new(),
        };
        // Whatever is unknown here may be from a later host API than the range says.
        let hint = if message.starts_with("unknown ") {
            ". The module may need a newer version of Streamline"
        } else {
            ""
        };
        invalid(format!("{place}{message}{hint}"))
    })
}

fn invalid(message: String) -> ManifestError {
    ManifestError::Invalid(message.chars().take(MAX_MESSAGE_LENGTH).collect())
}

fn check_unique<T: Eq + Hash + fmt::Display>(
    field: &str,
    items: impl IntoIterator<Item = T>,
) -> Result<(), String> {
    let mut seen = HashSet::new();
    for item in items {
        if let Some(twice) = seen.replace(item) {
            return Err(format!("`{field}` has {twice} twice"));
        }
    }
    Ok(())
}

/// The logic of a module only has the names in WIT, so there each of them has to be one interface.
fn check_one_name_in_wit<'a>(
    field: &str,
    interfaces: impl IntoIterator<Item = &'a InterfaceId>,
) -> Result<(), String> {
    let mut by_wit_name = HashMap::new();
    for interface in interfaces {
        if let Some(other) = by_wit_name.insert(interface.in_wit(), interface) {
            return Err(format!(
                "`{field}` has {other} and {interface}, which are one name in WIT"
            ));
        }
    }
    Ok(())
}

fn smallest_window() -> Size {
    Size {
        width: *WINDOW_WIDTH.start(),
        height: *WINDOW_HEIGHT.start(),
    }
}

fn yes() -> bool {
    true
}

fn version<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Version, D::Error> {
    parsed_version(deserializer, "a version such as \"1.2.0\"")
}

fn version_range<'de, D: Deserializer<'de>>(deserializer: D) -> Result<VersionReq, D::Error> {
    parsed_version(deserializer, "a version range such as \"^1.0.0\"")
}

fn web_address<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Url>, D::Error> {
    let address: Url = parse(&String::deserialize(deserializer)?, "a web address")?;
    let problem = if !matches!(address.scheme(), "http" | "https") {
        "it has to start with https:// or http://"
    } else if !address.username().is_empty() || address.password().is_some() {
        // In `https://example.org@evil.example/` the site is the second name, not the first.
        "it may not have a user name or a password"
    } else {
        return Ok(Some(address));
    };
    Err(D::Error::custom(format!(
        "{:?} is not a web address for a homepage: {problem}",
        address.as_str()
    )))
}

fn parsed_version<'de, D, T>(deserializer: D, expected: &str) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: FromStr<Err: fmt::Display>,
{
    let text = String::deserialize(deserializer)?;
    if text.len() > MAX_VERSION_LENGTH {
        return Err(D::Error::custom(format!(
            "{expected} has {MAX_VERSION_LENGTH} characters at most, and this one has {}",
            text.len()
        )));
    }
    parse(&text, expected)
}

fn parse<T: FromStr<Err: fmt::Display>, E: serde::de::Error>(
    text: &str,
    expected: &str,
) -> Result<T, E> {
    text.parse()
        .map_err(|err| E::custom(format!("{text:?} is not {expected}: {err}")))
}

fn line<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let text = String::deserialize(deserializer)?;
    check_line(&text).map_err(D::Error::custom)?;
    Ok(text)
}

fn setting_key<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let key = String::deserialize(deserializer)?;
    let is_key = key.len() <= MAX_KEY_LENGTH
        && key.starts_with(|first: char| first.is_ascii_alphabetic())
        && key.chars().all(|letter| letter.is_ascii_alphanumeric());
    if is_key {
        Ok(key)
    } else {
        Err(D::Error::custom(format!(
            "{key:?} is not the key of a setting, such as \"compactView\": letters and digits, a \
             letter first, {MAX_KEY_LENGTH} characters at most"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: &str = r#"
id = "com.alice.jingles"
name = "Jingles"
version = "1.2.0"
author = "Alice"
hostApi = "^1.0.0"
kind = "window"

[ui]
defaultSize = { width = 480, height = 320 }
"#;

    const HEADLESS: &str = r#"
id = "com.alice.logger"
name = "Logger"
version = "0.3.0-beta.1"
author = "Alice"
hostApi = "1"
kind = "headless"
"#;

    /// The manifest with `line` in front of its first table.
    fn with(manifest: &str, line: &str) -> String {
        match manifest.split_once("\n[") {
            Some((fields, tables)) => format!("{fields}{line}\n\n[{tables}"),
            None => format!("{manifest}{line}\n"),
        }
    }

    fn refusal(text: &str) -> String {
        match Manifest::parse(text) {
            Ok(_) => panic!("accepted:\n{text}"),
            Err(err) => err.to_string(),
        }
    }

    fn assert_refused(text: &str, expected_parts: &[&str]) {
        let message = refusal(text);
        for part in expected_parts {
            assert!(message.contains(part), "no {part:?} in: {message}");
        }
    }

    #[test]
    fn a_window_module_needs_only_a_few_fields() {
        let manifest = Manifest::parse(WINDOW).unwrap();

        assert_eq!(manifest.id.as_str(), "com.alice.jingles");
        assert_eq!(manifest.name.in_language("en"), "Jingles");
        assert_eq!(manifest.version, Version::new(1, 2, 0));
        assert_eq!(manifest.author, "Alice");
        assert_eq!(manifest.homepage, None);
        assert_eq!(manifest.kind, Kind::Window);
        assert!(!manifest.singleton);
        assert_eq!(
            manifest.ui,
            Some(WindowUi {
                default_size: Size {
                    width: 480,
                    height: 320
                },
                minimum_size: Size {
                    width: 200,
                    height: 150
                },
                popout: true,
            })
        );
        assert_eq!(manifest.implements, []);
        assert_eq!(manifest.requires, []);
        assert_eq!(manifest.settings, []);
    }

    #[test]
    fn a_headless_module_has_no_window() {
        let manifest = Manifest::parse(HEADLESS).unwrap();

        assert_eq!(manifest.kind, Kind::Headless);
        assert_eq!(manifest.ui, None);
        assert_eq!(manifest.version.to_string(), "0.3.0-beta.1");
    }

    #[test]
    fn a_manifest_with_every_field_reads_whole() {
        let manifest = Manifest::parse(
            r#"
id = "com.alice.jingles"
name = { en = "Jingles", nl = "Deuntjes" }
version = "1.2.0"
author = "Alice"
homepage = "https://example.org/jingles"
hostApi = ">=1.0.0, <2.0.0"
kind = "window"
singleton = true
implements = ["acme:jingles@1", "acme:jingles@2"]
requires = [
    { interface = "streamline:deck@1", access = "control" },
    { interface = "streamline:now-playing-source@1", access = "read" },
]

[ui]
defaultSize = { width = 480, height = 320 }
minimumSize = { width = 480, height = 200 }
popout = false

[[settings]]
key = "showTitles"
label = { en = "Show titles", nl = "Titels tonen" }
type = "switch"
default = true
shared = false

[[settings]]
key = "askFirst"
label = "Ask first"
type = "switch"
default = false
"#,
        )
        .unwrap();

        assert_eq!(manifest.name.in_language("nl"), "Deuntjes");
        assert_eq!(
            manifest.homepage.unwrap().as_str(),
            "https://example.org/jingles"
        );
        assert!(manifest.singleton);
        let implements: Vec<_> = manifest
            .implements
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(implements, ["acme:jingles@1", "acme:jingles@2"]);
        assert_eq!(
            manifest.requires,
            [
                Requirement {
                    interface: "streamline:deck@1".parse().unwrap(),
                    access: Access::Control
                },
                Requirement {
                    interface: "streamline:now-playing-source@1".parse().unwrap(),
                    access: Access::Read
                }
            ]
        );
        let ui = manifest.ui.unwrap();
        assert_eq!(ui.minimum_size.height, 200);
        assert!(!ui.popout);
        let [show_titles, ask_first] = &manifest.settings[..] else {
            panic!("two settings");
        };
        assert_eq!(show_titles.key, "showTitles");
        assert_eq!(show_titles.label.in_language("nl"), "Titels tonen");
        assert_eq!(show_titles.setting_type, SettingType::Switch);
        assert!(show_titles.default);
        assert!(!ask_first.default);
    }

    #[test]
    fn a_field_the_manifest_needs_is_named_when_it_is_missing() {
        for field in ["id", "name", "version", "author", "hostApi", "kind"] {
            let without: String = WINDOW
                .lines()
                .filter(|line| !line.starts_with(&format!("{field} =")))
                .map(|line| format!("{line}\n"))
                .collect();

            assert_eq!(refusal(&without), format!("missing field `{field}`"));
        }
    }

    #[test]
    fn an_unknown_field_is_named_with_its_line() {
        assert_refused(
            &WINDOW.replace("author", "autor"),
            &["line 5", "unknown field `autor`", "`author`"],
        );
        assert_refused(
            &format!("{WINDOW}resizable = true"),
            &["line 11", "unknown field `resizable`", "`popout`"],
        );
        assert_refused(
            &WINDOW.replace("height = 320", "height = 320, depth = 1"),
            &["line 10", "unknown field `depth`"],
        );
        assert_refused(
            &with(
                WINDOW,
                r#"requires = [{ interface = "acme:mixer@1", access = "read", optional = true }]"#,
            ),
            &["line 8", "unknown field `optional`"],
        );
    }

    #[test]
    fn the_fields_of_later_host_apis_are_refused_by_name() {
        for (field, tables) in [
            ("ports", "[[ports]]\nname = \"out\"\nkind = \"audio\""),
            ("actions", "[[actions]]\nid = \"talk\"\nhold = true"),
            ("dsp", "[[dsp]]\nname = \"gain\""),
        ] {
            assert_refused(
                &format!("{WINDOW}\n{tables}\n"),
                &[&format!("unknown field `{field}`")],
            );
        }
    }

    /// The author may have given a range that is too wide, and then the user reads this.
    #[test]
    fn something_unknown_may_need_a_newer_streamline() {
        let hint = "The module may need a newer version of Streamline";
        for text in [
            format!("{WINDOW}\n[[ports]]\nname = \"out\"\n"),
            format!("{WINDOW}resizable = true"),
            format!(
                "{WINDOW}{}",
                setting("speed").replace("\"switch\"", "\"number\"")
            ),
        ] {
            let message = refusal(&text);

            assert!(message.ends_with(hint), "{message}");
        }
        assert!(!refusal(&WINDOW.replace("1.2.0", "1.2")).contains(hint));
    }

    #[test]
    fn a_module_for_another_host_api_is_told_so_before_anything_else() {
        for range in ["^2.0.0", "^1.1", "<1.0.0", "=1.0.1", "^0.9"] {
            let manifest = WINDOW.replace("^1.0.0", range);
            let expected = Err(ManifestError::HostApi {
                needed: VersionReq::parse(range).unwrap(),
            });

            assert_eq!(Manifest::parse(&manifest), expected);
            assert_eq!(
                Manifest::parse(&format!("{manifest}\n[[ports]]\nname = \"out\"\n")),
                expected
            );
        }
        assert_refused(
            &WINDOW.replace("^1.0.0", "^2.0.0"),
            &["host API ^2.0.0", "1.0.0"],
        );
    }

    #[test]
    fn a_range_that_reaches_the_next_major_host_api_is_refused() {
        for range in ["*", ">=1.0.0", ">0.9", "<=2", ">=1.0.0, <3.0.0", "<2.0.1"] {
            let manifest = WINDOW.replace("^1.0.0", range);
            for text in [
                &manifest,
                &format!("{manifest}\n[[ports]]\nname = \"out\"\n"),
            ] {
                assert_refused(text, &["`hostApi`", range, "2.0.0", "such as \"^1.0.0\""]);
            }
        }
        for range in [
            "1",
            "1.*",
            "~1.0",
            "=1.0.0",
            "<=1",
            "<2",
            ">=1.0.0, <2.0.0",
            ">=0.9.0, <2.0.0",
        ] {
            assert_eq!(
                Manifest::parse(&WINDOW.replace("^1.0.0", range)).err(),
                None,
                "{range}"
            );
        }
    }

    #[test]
    fn a_version_or_a_range_that_is_not_semver_is_refused() {
        for version in ["1", "1.2", "v1.2.0", "1.2.0.0", "01.2.0", "latest", ""] {
            assert_refused(
                &WINDOW.replace("1.2.0", version),
                &["line 4", &format!("{version:?}"), "is not a version"],
            );
        }
        for range in ["one", "1.x || 2.x", "^1.0.0 ^2", "", "^"] {
            assert_refused(
                &WINDOW.replace("^1.0.0", range),
                &["line 6", &format!("{range:?}"), "is not a version range"],
            );
        }
    }

    #[test]
    fn an_id_that_is_not_one_is_refused() {
        for id in [
            "deck",
            "library",
            "Alice.Jingles",
            "com.alice/../jingles",
            "",
        ] {
            assert_refused(
                &WINDOW.replace("com.alice.jingles", id),
                &[&format!("line 2, `id`: {id:?} is not a module id")],
            );
        }
    }

    #[test]
    fn an_id_with_a_device_name_is_told_what_is_wrong() {
        assert_refused(
            &WINDOW.replace("com.alice.jingles", "aux.mixer"),
            &["line 2, `id`: \"aux.mixer\"", "device name of Windows"],
        );
    }

    #[test]
    fn an_interface_that_is_not_one_is_refused() {
        assert_refused(
            &with(WINDOW, r#"implements = ["acme:jingles"]"#),
            &["line 8", r#""acme:jingles" is not an interface"#],
        );
        assert_refused(
            &with(
                WINDOW,
                r#"requires = [{ interface = "deck@1", access = "read" }]"#,
            ),
            &["line 8", r#""deck@1" is not an interface"#],
        );
        assert_refused(
            &with(
                WINDOW,
                r#"requires = [{ interface = "acme:mixer@1", access = "write" }]"#,
            ),
            &["line 8", "`write`", "`read` or `control`"],
        );
        assert_refused(
            &with(WINDOW, r#"requires = [{ interface = "acme:mixer@1" }]"#),
            &["line 8", "missing field `access`"],
        );
    }

    /// There are no permissions per module, and a package from before that may still list them.
    #[test]
    fn a_list_of_permissions_is_an_unknown_field() {
        assert_refused(
            &with(WINDOW, r#"capabilities = ["storage"]"#),
            &["line 8", "unknown field `capabilities`"],
        );
    }

    #[test]
    fn two_interfaces_with_one_name_in_wit_cant_be_in_one_list() {
        let both = |field: &str, each: fn(&str) -> String| {
            let [one, other] = ["com.alice-b:list@1", "com.alice.b:list@1"].map(each);
            with(WINDOW, &format!("{field} = [{one}, {other}]"))
        };
        let expected = [
            "com.alice-b:list@1 and com.alice.b:list@1",
            "one name in WIT",
        ];

        assert_refused(&both("implements", |name| format!("{name:?}")), &expected);
        assert_refused(
            &both("requires", |name| {
                format!("{{ interface = {name:?}, access = \"read\" }}")
            }),
            &expected,
        );
    }

    #[test]
    fn nothing_is_in_a_list_twice() {
        assert_refused(
            &with(
                WINDOW,
                r#"implements = ["acme:jingles@1", "acme:list@1", "acme:jingles@1"]"#,
            ),
            &["`implements`", "acme:jingles@1", "twice"],
        );
        assert_refused(
            &with(
                WINDOW,
                r#"requires = [
                    { interface = "acme:mixer@1", access = "read" },
                    { interface = "acme:mixer@1", access = "control" },
                ]"#,
            ),
            &["`requires`", "acme:mixer@1", "twice"],
        );
        assert_refused(
            &format!("{WINDOW}{}{}", setting("askFirst"), setting("askFirst")),
            &["`settings`", "askFirst", "twice"],
        );
        assert_refused(&format!("{WINDOW}\n[ui]\n"), &["line 12", "duplicate key"]);
    }

    fn setting(key: &str) -> String {
        format!(
            "\n[[settings]]\nkey = \"{key}\"\nlabel = \"Ask first\"\ntype = \"switch\"\ndefault = true\n"
        )
    }

    #[test]
    fn sizes_have_to_fit_a_window_and_each_other() {
        let ui = |default_size: &str, minimum_size: &str| {
            WINDOW.replace(
                "defaultSize = { width = 480, height = 320 }",
                &format!("defaultSize = {default_size}\nminimumSize = {minimum_size}"),
            )
        };
        assert!(
            Manifest::parse(&ui(
                "{ width = 200, height = 150 }",
                "{ width = 200, height = 150 }"
            ))
            .is_ok()
        );
        for (default_size, minimum_size, expected_parts) in [
            (
                "{ width = 480, height = 320 }",
                "{ width = 481, height = 320 }",
                ["`ui.defaultSize`", "480 x 320", "481 x 320"],
            ),
            (
                "{ width = 480, height = 320 }",
                "{ width = 200, height = 321 }",
                ["`ui.defaultSize`", "480 x 320", "200 x 321"],
            ),
            (
                "{ width = 199, height = 320 }",
                "{ width = 200, height = 150 }",
                ["`ui.defaultSize`", "199 x 320", "200 x 150"],
            ),
            (
                "{ width = 480, height = 320 }",
                "{ width = 200, height = 0 }",
                ["`ui.minimumSize`", "200 x 0", "200 x 150"],
            ),
            (
                "{ width = 480, height = 10001 }",
                "{ width = 200, height = 150 }",
                ["`ui.defaultSize`", "480 x 10001", "10000 x 10000"],
            ),
        ] {
            assert_refused(&ui(default_size, minimum_size), &expected_parts);
        }
        for width in ["-480", "480.5", "99999999999", "\"480\"", "true"] {
            assert_refused(
                &WINDOW.replace("480", width),
                &["line 10, `ui.defaultSize.width`: ", "u32"],
            );
        }
        assert_refused(
            &WINDOW.replace("width = 480, ", ""),
            &["line 10, `ui.defaultSize`: missing field `width`"],
        );
    }

    #[test]
    fn only_a_window_module_has_the_fields_of_a_window() {
        assert_refused(
            WINDOW.split_once("[ui]").unwrap().0,
            &["`ui`", "window", "`defaultSize`"],
        );
        assert_refused(
            &WINDOW.replace("\"window\"", "\"headless\""),
            &["`ui`", "headless"],
        );
        assert_refused(
            &with(HEADLESS, "singleton = true"),
            &["`singleton`", "headless"],
        );
        assert_refused(
            &WINDOW.replace("\"window\"", "\"service\""),
            &["line 7, `kind`: ", "`service`", "`window` or `headless`"],
        );
    }

    #[test]
    fn a_setting_belongs_to_a_window_unless_the_module_shares_it() {
        let shares = |manifest: &str, line: &str| {
            let manifest =
                Manifest::parse(&format!("{manifest}{}{line}\n", setting("askFirst"))).unwrap();
            manifest.shares(&manifest.settings[0])
        };
        let singleton = with(WINDOW, "singleton = true");

        assert!(!shares(WINDOW, ""));
        assert!(shares(WINDOW, "shared = true"));
        assert!(shares(&singleton, ""));
        assert!(!shares(&singleton, "shared = false"));
        assert!(shares(HEADLESS, ""));
        assert!(shares(HEADLESS, "shared = true"));
        assert_refused(
            &format!("{HEADLESS}{}shared = false\n", setting("askFirst")),
            &["askFirst", "`shared = false`", "headless"],
        );
    }

    #[test]
    fn a_setting_that_does_not_read_is_refused() {
        let with_setting =
            |from: &str, to: &str| format!("{WINDOW}{}", setting("askFirst").replacen(from, to, 1));
        for key in [
            "",
            "ask first",
            "ask-first",
            "1st",
            "__proto__",
            "ask.first",
        ] {
            assert_refused(
                &with_setting("askFirst", key),
                &[
                    "line 13",
                    &format!("{key:?}"),
                    "is not the key of a setting",
                ],
            );
        }
        assert_refused(
            &with_setting("\"switch\"", "\"number\""),
            &["line 15", "`number`", "`switch`"],
        );
        assert_refused(
            &with_setting("default = true", "default = 1"),
            &["line 16", "a boolean"],
        );
        for (field, line) in [
            ("key", "key = \"askFirst\"\n"),
            ("label", "label = \"Ask first\"\n"),
            ("type", "type = \"switch\"\n"),
            ("default", "default = true\n"),
        ] {
            assert_refused(
                &with_setting(line, ""),
                &["line 12", &format!("missing field `{field}`")],
            );
        }
        assert_refused(
            &with_setting("default = true", "default = true\nhelp = \"\""),
            &["line 17", "unknown field `help`"],
        );
    }

    #[test]
    fn a_text_the_app_shows_is_one_line() {
        let too_long = "a".repeat(101);
        for text in ["", "   ", "two\\nlines", "bell\\u0007", &too_long] {
            assert_refused(
                &WINDOW.replace("\"Jingles\"", &format!("\"{text}\"")),
                &["line 3", "one line of 1 to 100 characters"],
            );
            assert_refused(
                &WINDOW.replace("\"Alice\"", &format!("\"{text}\"")),
                &["line 5", "one line of 1 to 100 characters"],
            );
        }
        assert!(Manifest::parse(&WINDOW.replace("Jingles", &"é".repeat(100))).is_ok());
    }

    #[test]
    fn a_text_per_language_has_at_least_english() {
        let name = |languages: &str| WINDOW.replace("\"Jingles\"", languages);
        let manifest = Manifest::parse(&name(
            r#"{ en = "Jingles", nl = "Deuntjes", pt-BR = "Vinhetas" }"#,
        ))
        .unwrap();

        assert_eq!(manifest.name.in_language("nl"), "Deuntjes");
        assert_eq!(manifest.name.in_language("pt-BR"), "Vinhetas");
        assert_eq!(manifest.name.in_language("de"), "Jingles");
        assert_refused(
            &name(r#"{ nl = "Deuntjes" }"#),
            &["line 3", "`en`", "English"],
        );
        for language in ["Dutch", "n", "nl-", "pt_BR", "pt--BR"] {
            assert_refused(
                &name(&format!(
                    "{{ en = \"Jingles\", {language} = \"Deuntjes\" }}"
                )),
                &["line 3", &format!("{language:?} is not a language")],
            );
        }
        assert_refused(
            &name(r#"{ en = "Jingles", nl = "" }"#),
            &["line 3", "one line of 1 to 100 characters"],
        );
        for not_a_text in ["5", "[\"Jingles\"]", "{ en = 5 }"] {
            assert_refused(
                &name(not_a_text),
                &["line 3", "a text, or one per language"],
            );
        }
    }

    #[test]
    fn a_homepage_is_a_web_address() {
        let with_homepage = |homepage: &str| with(WINDOW, &format!("homepage = \"{homepage}\""));
        assert!(Manifest::parse(&with_homepage("http://example.org")).is_ok());
        for homepage in [
            "",
            "example.org",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "https://",
        ] {
            assert_refused(
                &with_homepage(homepage),
                &[
                    "line 8, `homepage`: ",
                    &format!("{homepage:?} is not a web address"),
                ],
            );
        }
    }

    #[test]
    fn a_homepage_has_no_user_name_and_no_password() {
        for homepage in [
            "https://example.org@evil.example/",
            "https://example.org:443@evil.example/",
            "https://:secret@evil.example/",
            "https://example.org%2Fjingles@evil.example/",
        ] {
            assert_refused(
                &with(WINDOW, &format!("homepage = \"{homepage}\"")),
                &["line 8, `homepage`: ", "user name or a password"],
            );
        }
        assert!(
            Manifest::parse(&with(
                WINDOW,
                r#"homepage = "https://example.org/@alice?to=a@b""#
            ))
            .is_ok()
        );
    }

    #[test]
    fn a_text_that_is_not_toml_is_refused_with_its_line() {
        assert_refused(&WINDOW.replace("\"Alice\"", "Alice"), &["line 5"]);
        assert_refused("\0\u{1}\u{2}", &["line 1"]);
        assert_refused("PK\u{3}\u{4}", &["line 1"]);
    }

    #[test]
    fn a_manifest_saved_by_an_editor_on_windows_reads_the_same() {
        let saved = format!("\u{feff}{}", WINDOW.replace('\n', "\r\n"));

        assert_eq!(Manifest::parse(&saved), Manifest::parse(WINDOW));
        assert_refused(&saved.replace("Alice\"", "Alice"), &["line 5"]);
    }

    #[test]
    fn a_text_that_is_too_large_is_refused_without_reading_it() {
        let padded = |bytes: usize| {
            let comment = "#".repeat(bytes - WINDOW.len());
            format!("{WINDOW}{comment}")
        };

        assert!(Manifest::parse(&padded(MAX_MANIFEST_BYTES)).is_ok());
        assert_eq!(
            Manifest::parse(&padded(MAX_MANIFEST_BYTES + 1)),
            Err(ManifestError::TooLarge(MAX_MANIFEST_BYTES + 1))
        );
        assert_eq!(
            Manifest::parse(&"a".repeat(1 << 20)),
            Err(ManifestError::TooLarge(1 << 20))
        );
    }

    #[test]
    fn deep_and_endless_values_are_refused_with_a_short_message() {
        let long = "a".repeat(30_000);
        for text in [
            "a = ".to_owned() + &"[".repeat(60_000),
            "a = ".to_owned() + &"{a=".repeat(20_000),
            "a.".repeat(30_000) + "a = 1",
            format!("[{}a]", "a.".repeat(30_000)),
            format!("[{}a]\nb = 1", "a.".repeat(75)).repeat(400),
            WINDOW.replace("com.alice.jingles", &long),
            WINDOW.replace("\"window\"", &format!("\"{}\"", "é".repeat(30_000))),
            with(WINDOW, &format!("{long} = 1")),
            WINDOW.replace("1.2.0", &format!("1.2.0-{long}")),
            WINDOW.replace("^1.0.0", &format!("^2.0.0-{long}")),
            WINDOW.replace("^1.0.0", &format!("^1.0.0-{long}")),
            with(
                WINDOW,
                &format!("implements = [\"acme:{long}@1\", \"acme:{long}@1\"]"),
            ),
            format!("{WINDOW}{}{}", setting(&long), setting(&long)),
            format!("{HEADLESS}{}shared = false\n", setting(&long)),
        ] {
            let length = refusal(&text).chars().count();

            assert!(length <= MAX_MESSAGE_LENGTH, "{length} characters");
        }
    }

    #[test]
    fn versions_and_keys_have_a_maximum_length() {
        let version = |length: usize| format!("1.2.0-{}", "a".repeat(length - 6));
        let range = |length: usize| format!("^1.0.0-{}", "a".repeat(length - 7));
        let with_key = |length: usize| format!("{WINDOW}{}", setting(&"a".repeat(length)));

        for accepted in [
            WINDOW.replace("1.2.0", &version(100)),
            WINDOW.replace("^1.0.0", &range(100)),
            with_key(100),
        ] {
            assert_eq!(Manifest::parse(&accepted).err(), None);
        }
        for refused in [
            WINDOW.replace("1.2.0", &version(101)),
            WINDOW.replace("^1.0.0", &range(101)),
            with_key(101),
        ] {
            assert_refused(&refused, &["100 characters"]);
        }
    }

    #[test]
    fn the_longest_ordinary_message_fits_whole() {
        let message = refusal(&with(WINDOW, "resizable = true"));

        assert!(message.contains("`settings`"), "{message}");
        assert!(message.ends_with("of Streamline"), "{message}");
    }

    /// Deterministic, so a failure comes back.
    #[test]
    fn no_broken_variant_of_a_manifest_panics() {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut below = move |limit: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % limit as u64) as usize
        };
        let original: Vec<char> = format!("{WINDOW}{}", setting("askFirst")).chars().collect();
        let inserts: Vec<char> = "\"'\\[]{}=,.#\n\r\t -+_:@^*01eE\0é\u{feff}\u{202e}"
            .chars()
            .collect();
        for _ in 0..20_000 {
            let mut broken = original.clone();
            for _ in 0..=below(4) {
                let start = below(broken.len());
                let end = (start + below(12)).min(broken.len());
                match below(4) {
                    0 => {
                        broken.drain(start..end);
                    }
                    1 => broken.insert(start, inserts[below(inserts.len())]),
                    2 => broken[start] = inserts[below(inserts.len())],
                    _ => {
                        let copy = broken[start..end].to_vec();
                        let place = below(broken.len());
                        broken.splice(place..place, copy);
                    }
                }
            }
            let text: String = broken.into_iter().collect();
            if let Err(err) = Manifest::parse(&text) {
                assert!(!err.to_string().is_empty());
            }
        }
    }
}
