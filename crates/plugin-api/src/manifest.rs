//! `manifest.toml`: what a module says about itself, and what the host refuses it for.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::hash::Hash;
use std::ops::RangeInclusive;
use std::str::FromStr;

use semver::{Version, VersionReq};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use url::Url;

use crate::text::{check_line, shows_every_character};
use crate::{Access, HOST_API_VERSION, InterfaceId, ModuleId, Text, interfaces};

/// The most a manifest may hold. Who reads one from a package has to stop there too.
pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;

/// Of the message of a [`ManifestError`]. It quotes what it refuses, which may be most of the
/// manifest.
const MAX_MESSAGE_LENGTH: usize = 500;

const MAX_VERSION_LENGTH: usize = 100;
const MAX_KEY_LENGTH: usize = 100;

const MAX_PORTS: usize = 50;
const MAX_SETTINGS: usize = 50;
const MAX_CHOICES: usize = 50;
const MAX_ACTIONS: usize = 50;
/// In characters, and in every language.
const MAX_UNIT_LENGTH: usize = 16;
const MAX_TEXT_LENGTH: u32 = 1000;
/// Of the minimum and the maximum of a number.
const NUMBER_RANGE: RangeInclusive<f64> = -1e9..=1e9;
const STEP_RANGE: RangeInclusive<f64> = 1e-6..=1e9;
/// The most steps between 0 and the minimum or maximum that is further from it. A float holds about
/// 15 digits: with many more steps it can't tell a value between two steps from one on a step.
const MAX_STEPS: f64 = 1e12;

/// From the size below which the window manager doesn't let a window shrink.
const WINDOW_WIDTH: RangeInclusive<u32> = 200..=10_000;
const WINDOW_HEIGHT: RangeInclusive<u32> = 150..=10_000;

/// From a line of text to about what a dialog on a small screen has room for. It scrolls below that.
const SETTINGS_PAGE_HEIGHT: RangeInclusive<u32> = 40..=600;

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
    /// The versions of the host API it works with. The one of this host is among them.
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
    /// Where sound goes into it and comes out of it.
    #[serde(default)]
    pub ports: Vec<Port>,
    /// The settings that the app shows for it, in this order.
    #[serde(default)]
    pub settings: Vec<Setting>,
    /// The part of the settings dialog that the module draws itself, below the settings.
    pub settings_page: Option<SettingsPage>,
    /// What the user can give a key.
    #[serde(default)]
    pub actions: Vec<Action>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    /// It has windows in the layout.
    Window,
    /// It has no window and runs in the background.
    Headless,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WindowUi {
    /// See [`Manifest::window_title`].
    pub title: Option<Text>,
    /// What comes after the title until the user gives a window a name, such as "A" in "Deck: A".
    /// The module can also make one while it runs.
    pub window_name: Option<Text>,
    /// The size of a new window.
    pub default_size: Size,
    /// The size a window can't get smaller than.
    #[serde(default = "smallest_window")]
    pub minimum_size: Size,
    /// Whether a window can leave the main window and become one of the desktop.
    #[serde(default = "yes")]
    pub popout: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettingsPage {
    /// In CSS pixels. The dialog has this room for it from the start, so nothing moves when the page
    /// is there, or when what is in it changes.
    pub height: u32,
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

/// An end of the connections in the routing graph.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Port {
    /// What the routing graph knows it by.
    #[serde(deserialize_with = "port_name")]
    pub name: String,
    pub label: Text,
    #[serde(rename = "type")]
    pub kind: PortKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PortKind {
    Input,
    Output,
    /// An input that the module only listens to, as a ducker does to the microphone. Nothing of it
    /// may be in what comes out of the module.
    Sidechain,
}

/// Something that a module does when the user presses a key. Which key that is, is up to the user: the
/// module only gets the command.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Action {
    /// What the key of the user is kept with, so it stays the same in every version.
    #[serde(deserialize_with = "action_id")]
    pub id: String,
    pub label: Text,
    /// One that the module has for others, with the commands below.
    pub interface: InterfaceId,
    /// What the module gets when the key goes down. It takes no arguments.
    #[serde(deserialize_with = "command_name")]
    pub command: String,
    /// What it gets when the key goes up again. An action with one goes on for as long as the user
    /// holds the key.
    #[serde(default, deserialize_with = "release_command")]
    pub release_command: Option<String>,
}

impl Action {
    pub fn commands(&self) -> impl Iterator<Item = &str> {
        let commands = [Some(&self.command), self.release_command.as_ref()];
        commands.into_iter().flatten().map(String::as_str)
    }
}

/// What is wrong with the actions of a module, as far as they can tell on their own.
pub fn check_actions(actions: &[Action]) -> Result<(), String> {
    if actions.len() > MAX_ACTIONS {
        return Err(format!(
            "`actions` has {}, and {MAX_ACTIONS} is the most",
            actions.len()
        ));
    }
    check_unique("actions", actions.iter().map(|action| &action.id))?;
    let of_the_app = interfaces::all();
    for action in actions {
        let Action { id, interface, .. } = action;
        let Some((_, schema)) = of_the_app.iter().find(|(it, _)| it == interface) else {
            continue;
        };
        for command in action.commands() {
            if !schema.has_command(command) {
                return Err(format!(
                    "the action {id}: {interface} has no command `{command}`"
                ));
            }
            if interfaces::needs_arguments(interface, command) {
                return Err(format!(
                    "the action {id}: `{command}` of {interface} needs arguments, and a key gives none"
                ));
            }
        }
    }
    Ok(())
}

/// A setting that the app shows in the settings dialog of the module and keeps for it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(try_from = "SettingInManifest")]
pub struct Setting {
    /// The name the module reads the value by.
    pub key: String,
    pub label: Text,
    /// What its values can be, and the one until the user chooses another.
    pub kind: SettingKind,
    /// Whether the app has a control for it. Without one it is for the settings page of the module.
    pub in_form: bool,
    /// See [`Manifest::shares`].
    shared: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SettingKind {
    /// On or off.
    Switch { default: bool },
    /// From `minimum` to `maximum`, a whole number of times `step` above `minimum`.
    Number {
        default: f64,
        minimum: f64,
        maximum: f64,
        step: f64,
        unit: Option<Text>,
    },
    /// The `value` of one of the choices.
    Choice {
        default: String,
        choices: Vec<Choice>,
    },
    /// One line of `max_length` characters at most. It is not for a password: the app keeps and
    /// shows it as it is.
    Text { default: String, max_length: u32 },
}

impl SettingKind {
    /// Whether a setting of this kind can have the value. The settings dialog has the same rules, and
    /// one that was saved before an update of the module may not fit any more.
    pub fn takes(&self, value: &Value) -> bool {
        match self {
            SettingKind::Switch { .. } => value.is_boolean(),
            SettingKind::Number {
                minimum,
                maximum,
                step,
                ..
            } => value.as_f64().is_some_and(|number| {
                (*minimum..=*maximum).contains(&number) && is_on_step(number, *minimum, *step)
            }),
            SettingKind::Choice { choices, .. } => value
                .as_str()
                .is_some_and(|text| choices.iter().any(|choice| choice.value == text)),
            SettingKind::Text { max_length, .. } => value.as_str().is_some_and(|text| {
                !text.contains(['\n', '\r']) && text.chars().count() <= *max_length as usize
            }),
        }
    }

    pub fn default_value(&self) -> Value {
        match self {
            SettingKind::Switch { default } => (*default).into(),
            SettingKind::Number { default, .. } => (*default).into(),
            SettingKind::Choice { default, .. } | SettingKind::Text { default, .. } => {
                default.as_str().into()
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    /// What the module reads.
    #[serde(deserialize_with = "line")]
    pub value: String,
    /// What the user sees.
    pub label: Text,
}

/// A setting as it is written. Which fields it may have depends on its `type`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SettingInManifest {
    #[serde(deserialize_with = "setting_key")]
    key: String,
    label: Text,
    #[serde(rename = "type")]
    setting_type: SettingType,
    default: DefaultInManifest,
    #[serde(default = "yes")]
    form: bool,
    shared: Option<bool>,
    minimum: Option<f64>,
    maximum: Option<f64>,
    step: Option<f64>,
    unit: Option<Text>,
    choices: Option<Vec<Choice>>,
    max_length: Option<u32>,
}

/// A default as it is written, before it is known what the setting takes.
#[derive(Deserialize)]
#[serde(
    untagged,
    expecting = "expected `default` to be true or false, a number or a text"
)]
enum DefaultInManifest {
    Switch(bool),
    Whole(i64),
    Number(f64),
    Text(String),
}

impl fmt::Display for DefaultInManifest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DefaultInManifest::Switch(default) => write!(formatter, "{default}"),
            DefaultInManifest::Whole(default) => write!(formatter, "{default}"),
            DefaultInManifest::Number(default) => write!(formatter, "{default}"),
            DefaultInManifest::Text(default) => write!(formatter, "{default:?}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
enum SettingType {
    Switch,
    Number,
    Choice,
    Text,
}

impl TryFrom<SettingInManifest> for Setting {
    type Error = String;

    fn try_from(mut setting: SettingInManifest) -> Result<Self, Self::Error> {
        let kind = setting
            .kind()
            .map_err(|problem| format!("the setting {}: {problem}", setting.key))?;
        Ok(Setting {
            key: setting.key,
            label: setting.label,
            kind,
            in_form: setting.form,
            shared: setting.shared,
        })
    }
}

impl SettingInManifest {
    fn kind(&mut self) -> Result<SettingKind, String> {
        self.check_fields()?;
        match self.setting_type {
            SettingType::Switch => match self.default {
                DefaultInManifest::Switch(default) => Ok(SettingKind::Switch { default }),
                _ => Err(self.wrong_default("true or false")),
            },
            SettingType::Number => self.number(),
            SettingType::Choice => self.choice(),
            SettingType::Text => self.text(),
        }
    }

    /// A field of another kind is a mistake, and not one to read over.
    fn check_fields(&self) -> Result<(), String> {
        let (kind, its_fields): (_, &[&str]) = match self.setting_type {
            SettingType::Switch => ("a switch", &[]),
            SettingType::Number => ("a number", &["minimum", "maximum", "step", "unit"]),
            SettingType::Choice => ("a choice", &["choices"]),
            SettingType::Text => ("a text", &["maxLength"]),
        };
        let given = [
            ("minimum", self.minimum.is_some()),
            ("maximum", self.maximum.is_some()),
            ("step", self.step.is_some()),
            ("unit", self.unit.is_some()),
            ("choices", self.choices.is_some()),
            ("maxLength", self.max_length.is_some()),
        ];
        let stray = given
            .iter()
            .find(|(field, is_given)| *is_given && !its_fields.contains(field));
        match stray {
            Some((field, _)) => Err(format!("`{field}` is not a field of {kind}")),
            None => Ok(()),
        }
    }

    fn wrong_default(&self, expected: &str) -> String {
        format!("`default` is {}, and it has to be {expected}", self.default)
    }

    fn number(&mut self) -> Result<SettingKind, String> {
        let minimum = in_range("minimum", needed("minimum", self.minimum)?, NUMBER_RANGE)?;
        let maximum = in_range("maximum", needed("maximum", self.maximum)?, NUMBER_RANGE)?;
        let step = in_range("step", needed("step", self.step)?, STEP_RANGE)?;
        if minimum > maximum {
            return Err(format!(
                "`minimum` is {minimum}, above `maximum`, which is {maximum}"
            ));
        }
        let largest = minimum.abs().max(maximum.abs());
        let least = largest / MAX_STEPS;
        if step < least {
            return Err(format!(
                "`step` is {step}, too small for numbers as large as {largest}: it has to be at least {least}"
            ));
        }
        let default = match self.default {
            DefaultInManifest::Whole(default) => default as f64,
            DefaultInManifest::Number(default) => default,
            _ => return Err(self.wrong_default("a number")),
        };
        let default = in_range("default", default, minimum..=maximum)?;
        if !is_on_step(default, minimum, step) {
            return Err(format!(
                "`default` is {default}, which steps of {step} from {minimum} don't reach"
            ));
        }
        let unit = self.unit.take();
        if let Some(length) = unit.as_ref().map(Text::longest)
            && length > MAX_UNIT_LENGTH
        {
            return Err(format!(
                "`unit` has {length} characters, and {MAX_UNIT_LENGTH} is the most"
            ));
        }
        Ok(SettingKind::Number {
            default,
            minimum,
            maximum,
            step,
            unit,
        })
    }

    fn choice(&mut self) -> Result<SettingKind, String> {
        let choices = needed("choices", self.choices.take())?;
        if !(1..=MAX_CHOICES).contains(&choices.len()) {
            return Err(format!(
                "`choices` has {}, and a choice has 1 to {MAX_CHOICES}",
                choices.len()
            ));
        }
        check_unique("choices", choices.iter().map(|choice| &choice.value))?;
        let DefaultInManifest::Text(default) = &self.default else {
            return Err(self.wrong_default("a text"));
        };
        if !choices.iter().any(|choice| choice.value == *default) {
            return Err(format!(
                "`default` is {default:?}, which is not the `value` of a choice"
            ));
        }
        Ok(SettingKind::Choice {
            default: default.clone(),
            choices,
        })
    }

    fn text(&self) -> Result<SettingKind, String> {
        let max_length = needed("maxLength", self.max_length)?;
        if !(1..=MAX_TEXT_LENGTH).contains(&max_length) {
            return Err(format!(
                "`maxLength` is {max_length}, and it has to be from 1 to {MAX_TEXT_LENGTH}"
            ));
        }
        let DefaultInManifest::Text(default) = &self.default else {
            return Err(self.wrong_default("a text"));
        };
        let length = default.chars().count();
        if length > max_length as usize {
            return Err(format!(
                "`default` has {length} characters, and `maxLength` is {max_length}"
            ));
        }
        if !shows_every_character(default) {
            return Err(
                "`default` may not have more than one line, or a character nobody sees".to_owned(),
            );
        }
        Ok(SettingKind::Text {
            default: default.clone(),
            max_length,
        })
    }
}

fn needed<T>(field: &str, value: Option<T>) -> Result<T, String> {
    value.ok_or_else(|| format!("`{field}` is missing"))
}

/// Whether `value` is `minimum` plus a whole number of steps, as close as a float can tell. A
/// decimal such as 0.1 isn't exact in binary, and the error grows with the size of the numbers.
/// [`MAX_STEPS`] keeps what is allowed for that far below half a step.
fn is_on_step(value: f64, minimum: f64, step: f64) -> bool {
    let steps = (value - minimum) / step;
    let float_error = 4.0 * f64::EPSILON * value.abs().max(minimum.abs()) / step;
    (steps - steps.round()).abs() <= float_error
}

/// Also refuses what is not a number, and the infinite ones.
fn in_range(field: &str, number: f64, range: RangeInclusive<f64>) -> Result<f64, String> {
    if range.contains(&number) {
        Ok(number)
    } else {
        Err(format!(
            "`{field}` is {number}, and it has to be from {} to {}",
            range.start(),
            range.end()
        ))
    }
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
    /// The module goes on to this version of the host API without having been tried with it, and
    /// can't be read.
    #[error("the module was never tested with host API {host_api}: {problem}")]
    NeverTested { host_api: Version, problem: String },
    #[error("{0}")]
    Invalid(String),
}

impl Manifest {
    /// Reads the text of a `manifest.toml` and checks it.
    pub fn parse(text: &str) -> Result<Manifest, ManifestError> {
        Manifest::parse_for(text, &HOST_API_VERSION)
    }

    fn parse_for(text: &str, host_api: &Version) -> Result<Manifest, ManifestError> {
        if text.len() > MAX_MANIFEST_BYTES {
            return Err(ManifestError::TooLarge(text.len()));
        }
        // On its own and first: a manifest for a later host API may have fields that this one
        // doesn't know, and then the version is what is wrong.
        let NeededHostApi { host_api: needed } = read(text)?;
        if !needed.matches(host_api) {
            return Err(ManifestError::HostApi { needed });
        }
        read(text)
            .and_then(|manifest: Manifest| {
                manifest.check().map_err(invalid)?;
                Ok(manifest)
            })
            .map_err(|err| match err {
                ManifestError::Invalid(problem) if never_tested(&needed, host_api) => {
                    ManifestError::NeverTested {
                        host_api: host_api.clone(),
                        problem,
                    }
                }
                err => err,
            })
    }

    /// Whether nobody can have tried the module with this host API: its `hostApi` has no end, and
    /// started at an earlier major version, such as `>=1.0` on host API 2.
    pub fn never_tested(&self, host_api: &Version) -> bool {
        never_tested(&self.host_api, host_api)
    }

    /// The part of the title of its windows that the user can't change, such as "Deck" in "Deck: A".
    /// Without one of its own it is the name of the module.
    pub fn window_title(&self) -> &Text {
        let title = self.ui.as_ref().and_then(|ui| ui.title.as_ref());
        title.unwrap_or(&self.name)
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
        if self.ports.len() > MAX_PORTS {
            return Err(format!(
                "`ports` has {}, and {MAX_PORTS} is the most",
                self.ports.len()
            ));
        }
        check_unique("ports", self.ports.iter().map(|port| &port.name))?;
        if self.settings.len() > MAX_SETTINGS {
            return Err(format!(
                "`settings` has {}, and {MAX_SETTINGS} is the most",
                self.settings.len()
            ));
        }
        check_unique("settings", self.settings.iter().map(|setting| &setting.key))?;
        self.check_settings_page()?;
        let mut actions = self.actions.iter();
        if let Some(action) = actions.find(|it| !self.implements.contains(&it.interface)) {
            return Err(format!(
                "the action {}: {} is not in `implements`, and a key only gives the module itself a \
                 command",
                action.id, action.interface
            ));
        }
        let app_has = interfaces::all().map(|(interface, _)| interface);
        let mut of_the_app = (self.actions.iter()).filter(|it| it.interface.is_of_the_app());
        if let Some(action) = of_the_app.find(|it| !app_has.contains(&it.interface)) {
            return Err(format!(
                "the action {}: this version of Streamline has no {}",
                action.id, action.interface
            ));
        }
        check_actions(&self.actions)?;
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

    fn check_settings_page(&self) -> Result<(), String> {
        let hidden = self.settings.iter().find(|setting| !setting.in_form);
        match (&self.settings_page, hidden) {
            (Some(SettingsPage { height }), _) if !SETTINGS_PAGE_HEIGHT.contains(height) => {
                Err(format!(
                    "`settingsPage.height` is {height}, and it has to be from {} to {}",
                    SETTINGS_PAGE_HEIGHT.start(),
                    SETTINGS_PAGE_HEIGHT.end()
                ))
            }
            (None, Some(setting)) => Err(format!(
                "the setting {} has `form = false`, so only a `settingsPage` can show it, and there \
                 is none",
                setting.key
            )),
            _ => Ok(()),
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

fn never_tested(range: &VersionReq, host_api: &Version) -> bool {
    host_api.major > 1
        && range.matches(&Version::new(u64::MAX, 0, 0))
        && range.matches(&Version::new(host_api.major - 1, u64::MAX, u64::MAX))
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

fn port_name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let name = String::deserialize(deserializer)?;
    let is_name = name.len() <= MAX_KEY_LENGTH
        && name.split('.').all(|part| {
            part.starts_with(|first: char| first.is_ascii_alphabetic())
                && part.chars().all(|letter| letter.is_ascii_alphanumeric())
        });
    if is_name {
        Ok(name)
    } else {
        Err(D::Error::custom(format!(
            "{name:?} is not the name of a port, such as \"out\" or \"in.a\": letters and digits, a \
             letter first, with dots in between, {MAX_KEY_LENGTH} characters at most"
        )))
    }
}

fn setting_key<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    key(
        deserializer,
        "the key of a setting, such as \"compactView\"",
    )
}

fn action_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    key(deserializer, "the id of an action, such as \"stopAll\"")
}

fn command_name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    key(
        deserializer,
        "the name of a command, such as \"loadIfIdle\"",
    )
}

fn release_command<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    command_name(deserializer).map(Some)
}

fn key<'de, D: Deserializer<'de>>(deserializer: D, expected: &str) -> Result<String, D::Error> {
    let key = String::deserialize(deserializer)?;
    let is_key = key.len() <= MAX_KEY_LENGTH
        && key.starts_with(|first: char| first.is_ascii_alphabetic())
        && key.chars().all(|letter| letter.is_ascii_alphanumeric());
    if is_key {
        Ok(key)
    } else {
        Err(D::Error::custom(format!(
            "{key:?} is not {expected}: letters and digits, a letter first, {MAX_KEY_LENGTH} \
             characters at most"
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
                title: None,
                window_name: None,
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
        assert_eq!(manifest.ports, []);
        assert_eq!(manifest.actions, []);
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
        assert_eq!(show_titles.kind, SettingKind::Switch { default: true });
        assert_eq!(ask_first.kind, SettingKind::Switch { default: false });
    }

    const SWITCH: &str = "type = \"switch\"\ndefault = true";
    const NUMBER: &str = "type = \"number\"\nminimum = -12\nmaximum = 12\nstep = 0.5\ndefault = 0";
    const CHOICE: &str = "type = \"choice\"\n\
        choices = [{ value = \"title\", label = \"Title\" }, { value = \"artist\", label = \"Artist\" }]\n\
        default = \"title\"";
    const TEXT: &str = "type = \"text\"\nmaxLength = 5\ndefault = \"Hello\"";

    /// A manifest with one setting, of which `fields` are those after the key and the label.
    fn with_setting(fields: &str) -> String {
        format!("{WINDOW}\n[[settings]]\nkey = \"volume\"\nlabel = \"Volume\"\n{fields}\n")
    }

    /// The fields without the line of `field`.
    fn without(fields: &str, field: &str) -> String {
        fields
            .lines()
            .filter(|line| !line.starts_with(&format!("{field} =")))
            .map(|line| format!("{line}\n"))
            .collect()
    }

    /// The fields with `value` for `field`.
    fn changed(fields: &str, field: &str, value: &str) -> String {
        format!("{}{field} = {value}", without(fields, field))
    }

    fn assert_setting_refused(fields: &str, expected: &str) {
        assert_refused(
            &with_setting(fields),
            &["settings", &format!("the setting volume: {expected}")],
        );
    }

    #[test]
    fn a_setting_can_be_a_number_a_choice_or_a_text() {
        let manifest = Manifest::parse(&format!(
            "{WINDOW}{}",
            r#"
[[settings]]
key = "gain"
label = "Gain"
type = "number"
minimum = -12
maximum = 12.5
step = 0.5
unit = "dB"
default = 0

[[settings]]
key = "wait"
label = "Wait"
type = "number"
minimum = 0
maximum = 1
step = 0.1
unit = { en = "seconds", nl = "seconden" }
default = 0.7

[[settings]]
key = "order"
label = "Order"
type = "choice"
choices = [
    { value = "title", label = { en = "Title", nl = "Titel" } },
    { value = "artist", label = "Artist" },
]
default = "artist"

[[settings]]
key = "greeting"
label = { en = "Greeting", nl = "Groet" }
type = "text"
maxLength = 40
default = ""
"#
        ))
        .unwrap();

        let [gain, wait, order, greeting] = &manifest.settings[..] else {
            panic!("four settings");
        };
        let SettingKind::Number {
            default,
            minimum,
            maximum,
            step,
            unit,
        } = &gain.kind
        else {
            panic!("a number: {:?}", gain.kind);
        };
        assert_eq!(
            (*default, *minimum, *maximum, *step),
            (0.0, -12.0, 12.5, 0.5)
        );
        assert_eq!(unit.as_ref().unwrap().in_language("nl"), "dB");
        let SettingKind::Number { default, unit, .. } = &wait.kind else {
            panic!("a number: {:?}", wait.kind);
        };
        assert_eq!(*default, 0.7);
        assert_eq!(unit.as_ref().unwrap().in_language("nl"), "seconden");
        let SettingKind::Choice { default, choices } = &order.kind else {
            panic!("a choice: {:?}", order.kind);
        };
        assert_eq!(default, "artist");
        let shown: Vec<_> = choices
            .iter()
            .map(|choice| (choice.value.as_str(), choice.label.in_language("nl")))
            .collect();
        assert_eq!(shown, [("title", "Titel"), ("artist", "Artist")]);
        assert_eq!(
            greeting.kind,
            SettingKind::Text {
                default: String::new(),
                max_length: 40
            }
        );
    }

    #[test]
    fn a_setting_needs_the_fields_of_its_kind() {
        for (fields, needed) in [
            (NUMBER, &["minimum", "maximum", "step"][..]),
            (CHOICE, &["choices"]),
            (TEXT, &["maxLength"]),
        ] {
            for field in needed {
                assert_setting_refused(&without(fields, field), &format!("`{field}` is missing"));
            }
        }
        assert_refused(
            &with_setting(&without(SWITCH, "default")),
            &["missing field `default`"],
        );
    }

    #[test]
    fn a_field_of_another_kind_is_refused() {
        for (fields, field, value, kind) in [
            (SWITCH, "minimum", "1", "a switch"),
            (SWITCH, "maxLength", "1", "a switch"),
            (NUMBER, "choices", "[]", "a number"),
            (NUMBER, "maxLength", "4", "a number"),
            (CHOICE, "unit", "\"dB\"", "a choice"),
            (TEXT, "maximum", "4", "a text"),
            (TEXT, "step", "4", "a text"),
        ] {
            assert_setting_refused(
                &changed(fields, field, value),
                &format!("`{field}` is not a field of {kind}"),
            );
        }
    }

    #[test]
    fn a_setting_takes_its_default_and_what_the_user_can_choose() {
        let numbers: Vec<Value> = [-12.0, 0.5, 12.0].map(Value::from).to_vec();
        for (fields, taken, refused) in [
            (SWITCH, vec![true.into()], vec![1.into(), "true".into()]),
            (NUMBER, numbers, vec![(-13).into(), 13.into(), "0".into()]),
            (
                CHOICE,
                vec!["artist".into()],
                vec!["Artist".into(), 0.into()],
            ),
            (
                TEXT,
                vec!["".into(), "\u{1f3b5}\u{e9}abc".into()],
                vec!["Hello!".into(), "a\nb".into(), "a\rb".into(), true.into()],
            ),
        ] {
            let manifest = Manifest::parse(&with_setting(fields)).unwrap();
            let kind = &manifest.settings[0].kind;

            assert!(kind.takes(&kind.default_value()), "{fields}");
            for value in taken {
                assert!(kind.takes(&value), "{value} in {fields}");
            }
            for value in refused.into_iter().chain([Value::Null]) {
                assert!(!kind.takes(&value), "{value} in {fields}");
            }
        }
        let tenths = with_setting(&changed(NUMBER, "step", "0.1"));
        let tenths = &Manifest::parse(&tenths).unwrap().settings[0].kind;
        assert!(tenths.takes(&0.3.into()));
        assert!(!tenths.takes(&0.35.into()));
    }

    #[test]
    fn a_default_has_to_fit_its_setting() {
        for (fields, default, expected) in [
            (
                SWITCH,
                "1",
                "`default` is 1, and it has to be true or false",
            ),
            (
                NUMBER,
                "\"0\"",
                "`default` is \"0\", and it has to be a number",
            ),
            (
                NUMBER,
                "13",
                "`default` is 13, and it has to be from -12 to 12",
            ),
            (
                NUMBER,
                "-12.5",
                "`default` is -12.5, and it has to be from -12 to 12",
            ),
            (
                NUMBER,
                "nan",
                "`default` is NaN, and it has to be from -12 to 12",
            ),
            (
                NUMBER,
                "0.25",
                "`default` is 0.25, which steps of 0.5 from -12 don't reach",
            ),
            (CHOICE, "true", "`default` is true, and it has to be a text"),
            (
                CHOICE,
                "\"album\"",
                "`default` is \"album\", which is not the `value` of a choice",
            ),
            (TEXT, "5", "`default` is 5, and it has to be a text"),
            (
                TEXT,
                "\"Hello!\"",
                "`default` has 6 characters, and `maxLength` is 5",
            ),
            (
                TEXT,
                "\"a\\nb\"",
                "`default` may not have more than one line, or a character nobody sees",
            ),
            (
                TEXT,
                "\"a\\u202Eb\"",
                "`default` may not have more than one line, or a character nobody sees",
            ),
        ] {
            assert_setting_refused(&changed(fields, "default", default), expected);
        }
    }

    /// A character is one, however many bytes it takes.
    #[test]
    fn the_length_of_a_text_is_in_characters() {
        let fields = changed(TEXT, "default", "\"h\u{e9}l\u{e8}n\"");

        assert!(Manifest::parse(&with_setting(&fields)).is_ok());
    }

    #[test]
    fn a_default_may_be_at_the_ends_of_its_range_and_on_a_step_of_a_fraction() {
        for (minimum, maximum, step, default) in [
            ("-12", "12", "0.5", "-12"),
            ("-12", "12", "0.5", "12"),
            ("0", "1", "0.1", "0.3"),
            ("0.1", "100", "0.1", "99.9"),
            ("5", "5", "1", "5"),
            ("0", "10", "3", "9"),
            ("0", "1000000000", "0.001", "611140851.308"),
            ("-1000000", "1000000", "0.000001", "0"),
        ] {
            let fields = format!(
                "type = \"number\"\nminimum = {minimum}\nmaximum = {maximum}\nstep = {step}\ndefault = {default}"
            );

            assert_eq!(
                Manifest::parse(&with_setting(&fields)).err(),
                None,
                "{fields}"
            );
        }
    }

    /// A float holds about 15 digits, so a value seems further from its step the larger it is.
    #[test]
    fn a_default_on_a_step_is_taken_whatever_the_size_of_the_numbers() {
        let typed = |count: u64, decimals: usize| {
            let one = 10u64.pow(decimals as u32);
            format!("{}.{:0decimals$}", count / one, count % one)
        };
        let all_over = (1..=100).flat_map(|i| {
            let count = i * 997_654_321;
            [
                ("0", "1000000000", "0.01", typed(count, 2)),
                ("0", "100000", "0.000001", typed(count, 6)),
            ]
        });
        let far_from_the_minimum = ("-1000000000", "1000000000", "0.01", "0.05".to_owned());
        let of_the_review = [
            ("0", "1000000000", "0.01", "635339284.79".to_owned()),
            ("0", "100000", "0.000001", "91034.074636".to_owned()),
        ];
        for (minimum, maximum, step, default) in
            all_over.chain(of_the_review).chain([far_from_the_minimum])
        {
            let fields = format!(
                "type = \"number\"\nminimum = {minimum}\nmaximum = {maximum}\nstep = {step}\ndefault = {default}"
            );

            assert_eq!(
                Manifest::parse(&with_setting(&fields)).err(),
                None,
                "{fields}"
            );
        }
    }

    #[test]
    fn a_default_between_steps_is_refused_however_large_the_step() {
        for default in ["1", "999999"] {
            let fields = format!(
                "type = \"number\"\nminimum = 0\nmaximum = 1000000\nstep = 1000000\ndefault = {default}"
            );

            assert_setting_refused(
                &fields,
                &format!("`default` is {default}, which steps of 1000000 from 0 don't reach"),
            );
        }
    }

    /// With many more steps a float can't tell a value between two steps from one on a step.
    #[test]
    fn a_step_too_small_for_the_numbers_is_refused() {
        for (minimum, maximum, step, largest, least) in [
            ("0", "1000000000", "0.000001", "1000000000", "0.001"),
            ("-1000000000", "0", "0.000999", "1000000000", "0.001"),
            ("0", "2000000", "0.000001", "2000000", "0.000002"),
        ] {
            let fields = format!(
                "type = \"number\"\nminimum = {minimum}\nmaximum = {maximum}\nstep = {step}\ndefault = {minimum}"
            );

            assert_setting_refused(
                &fields,
                &format!(
                    "`step` is {step}, too small for numbers as large as {largest}: it has to be at least {least}"
                ),
            );
        }
    }

    #[test]
    fn a_value_between_two_steps_is_refused_with_the_smallest_step_for_the_numbers() {
        let fields = "type = \"number\"\nminimum = 0\nmaximum = 1000000000\nstep = 0.001\ndefault = 611140851.3085";

        assert_setting_refused(
            fields,
            "`default` is 611140851.3085, which steps of 0.001 from 0 don't reach",
        );
    }

    #[test]
    fn a_number_has_limits_that_make_sense() {
        let range = "and it has to be from -1000000000 to 1000000000";
        let steps = "and it has to be from 0.000001 to 1000000000";
        for (field, value, expected) in [
            ("minimum", "nan", format!("`minimum` is NaN, {range}")),
            ("minimum", "-inf", format!("`minimum` is -inf, {range}")),
            ("maximum", "inf", format!("`maximum` is inf, {range}")),
            (
                "maximum",
                "2000000000",
                format!("`maximum` is 2000000000, {range}"),
            ),
            (
                "minimum",
                "13",
                "`minimum` is 13, above `maximum`, which is 12".to_owned(),
            ),
            ("step", "0", format!("`step` is 0, {steps}")),
            ("step", "-1", format!("`step` is -1, {steps}")),
            ("step", "nan", format!("`step` is NaN, {steps}")),
            ("step", "inf", format!("`step` is inf, {steps}")),
            ("step", "0.0000001", format!("`step` is 0.0000001, {steps}")),
        ] {
            assert_setting_refused(&changed(NUMBER, field, value), &expected);
        }
    }

    #[test]
    fn a_unit_is_short() {
        let unit = |length| changed(NUMBER, "unit", &format!("\"{}\"", "s".repeat(length)));
        assert!(Manifest::parse(&with_setting(&unit(16))).is_ok());
        assert_setting_refused(&unit(17), "`unit` has 17 characters, and 16 is the most");
        assert_setting_refused(
            &changed(
                NUMBER,
                "unit",
                "{ en = \"s\", nl = \"seconden-en-meer-dan-dat\" }",
            ),
            "`unit` has 24 characters, and 16 is the most",
        );
    }

    #[test]
    fn a_choice_has_a_few_choices_with_values_of_their_own() {
        let choices = |count: usize| {
            let list: Vec<_> = (0..count)
                .map(|index| format!("{{ value = \"c{index}\", label = \"Choice\" }}"))
                .collect();
            changed(
                &changed(CHOICE, "default", "\"c0\""),
                "choices",
                &format!("[{}]", list.join(", ")),
            )
        };
        assert!(Manifest::parse(&with_setting(&choices(50))).is_ok());
        assert_setting_refused(&choices(0), "`choices` has 0, and a choice has 1 to 50");
        assert_setting_refused(&choices(51), "`choices` has 51, and a choice has 1 to 50");
        assert_setting_refused(
            &changed(
                CHOICE,
                "choices",
                "[{ value = \"title\", label = \"Title\" }, { value = \"title\", label = \"Name\" }]",
            ),
            "`choices` has title twice",
        );
        for (choice, expected) in [
            (
                "{ value = \"\", label = \"Title\" }",
                "is not a text the app can show",
            ),
            (
                "{ value = \"title\", label = \"\" }",
                "is not a text the app can show",
            ),
            ("{ value = \"title\" }", "missing field `label`"),
            (
                "{ value = \"title\", label = \"Title\", icon = \"x\" }",
                "unknown field `icon`",
            ),
        ] {
            assert_refused(
                &with_setting(&changed(CHOICE, "choices", &format!("[{choice}]"))),
                &["settings", expected],
            );
        }
    }

    #[test]
    fn a_text_has_a_maximum_length_that_makes_sense() {
        let max_length =
            |length: &str| changed(&changed(TEXT, "default", "\"\""), "maxLength", length);
        for length in ["1", "1000"] {
            assert!(Manifest::parse(&with_setting(&max_length(length))).is_ok());
        }
        for length in ["0", "1001"] {
            assert_setting_refused(
                &max_length(length),
                &format!("`maxLength` is {length}, and it has to be from 1 to 1000"),
            );
        }
        assert_refused(&with_setting(&max_length("-1")), &["settings", "-1"]);
    }

    #[test]
    fn a_module_has_so_many_settings_at_most() {
        let settings = |count: usize| {
            let all: String = (0..count)
                .map(|index| setting(&format!("s{index}")))
                .collect();
            format!("{WINDOW}{all}")
        };
        assert!(Manifest::parse(&settings(50)).is_ok());
        assert_refused(&settings(51), &["`settings` has 51, and 50 is the most"]);
    }

    const ACTION: &str = "label = \"Talk\"\ninterface = \"com.alice:voice@1\"\ncommand = \"talk\"";

    /// A module that implements `com.alice:voice@1`, with an action for each of these. `fields` are
    /// those after the id.
    fn with_actions(actions: &[(&str, &str)]) -> String {
        let actions = actions.iter().map(|(id, fields)| action(id, fields));
        let window = with(WINDOW, "implements = [\"com.alice:voice@1\"]");
        window + &actions.collect::<String>()
    }

    fn action(id: &str, fields: &str) -> String {
        format!("\n[[actions]]\nid = \"{id}\"\n{fields}\n")
    }

    #[test]
    fn an_action_has_a_command_and_one_for_letting_go_when_the_key_is_held() {
        let fields = r#"
label = { en = "Talk", nl = "Praten" }
interface = "com.alice:voice@1"
command = "talk"
releaseCommand = "stopTalking"
"#;
        let manifest = with_actions(&[("talk", fields), ("stopAll", ACTION)]);

        let actions = Manifest::parse(&manifest).unwrap().actions;

        let shown = actions.iter().map(|action| {
            let commands: Vec<_> = action.commands().collect();
            (action.id.as_str(), action.label.in_language("nl"), commands)
        });
        assert_eq!(
            shown.collect::<Vec<_>>(),
            [
                ("talk", "Praten", vec!["talk", "stopTalking"]),
                ("stopAll", "Talk", vec!["talk"]),
            ]
        );
        assert_eq!(actions[0].interface.to_string(), "com.alice:voice@1");
        assert_eq!(actions[1].release_command, None);
    }

    #[test]
    fn an_action_needs_an_id_a_label_an_interface_and_a_command() {
        let whole = with_actions(&[("talk", ACTION)]);
        assert!(Manifest::parse(&whole).is_ok());
        for field in ["label", "interface", "command"] {
            assert_refused(
                &with_actions(&[("talk", &without(ACTION, field))]),
                &["line 13", "actions", &format!("missing field `{field}`")],
            );
        }
        assert_refused(
            &whole.replace("id = \"talk\"\n", ""),
            &["line 13", "actions", "missing field `id`"],
        );
        for (field, value, expected) in [
            ("label", "\"\"", "is not a text the app can show"),
            ("label", "{ nl = \"Praten\" }", "`en` is missing"),
            ("interface", "\"voice\"", "\"voice\" is not an interface"),
            ("hold", "true", "unknown field `hold`"),
            ("key", "\"Space\"", "unknown field `key`"),
        ] {
            assert_refused(
                &with_actions(&[("talk", &changed(ACTION, field, value))]),
                &["actions", expected],
            );
        }
    }

    #[test]
    fn an_id_or_a_command_that_is_not_one_is_refused_in_an_action() {
        let long = "a".repeat(101);
        for name in ["", "1", "stop-all", "stop all", "stop.all", "é", &long] {
            let quoted = format!("{name:?}");
            assert_refused(
                &with_actions(&[(name, ACTION)]),
                &[
                    "line 14, `actions.id`",
                    &quoted,
                    "is not the id of an action",
                ],
            );
            for field in ["command", "releaseCommand"] {
                assert_refused(
                    &with_actions(&[("talk", &changed(ACTION, field, &quoted))]),
                    &["actions", field, &quoted, "is not the name of a command"],
                );
            }
        }
        let longest = "a".repeat(100);
        assert!(Manifest::parse(&with_actions(&[(&longest, ACTION)])).is_ok());
    }

    #[test]
    fn a_module_has_so_many_actions_at_most_and_each_has_its_own_id() {
        let ids: Vec<_> = (0..51).map(|index| format!("a{index}")).collect();
        let actions: Vec<_> = ids.iter().map(|id| (id.as_str(), ACTION)).collect();
        assert!(Manifest::parse(&with_actions(&actions[..50])).is_ok());
        assert_refused(
            &with_actions(&actions),
            &["`actions` has 51, and 50 is the most"],
        );
        assert_refused(
            &with_actions(&[("talk", ACTION), ("stop", ACTION), ("talk", ACTION)]),
            &["`actions` has talk twice"],
        );
    }

    /// The key of an action gives its own module a command, and no other one.
    #[test]
    fn an_action_is_for_an_interface_that_the_module_implements() {
        let of_another = changed(ACTION, "interface", "\"streamline:deck@1\"");

        assert_refused(
            &with_actions(&[("talk", &of_another)]),
            &[
                "the action talk",
                "streamline:deck@1 is not in `implements`",
            ],
        );
    }

    #[test]
    fn an_action_for_an_interface_of_the_app_has_one_of_its_commands() {
        let deck = |command: &str| {
            let fields = changed(ACTION, "interface", "\"streamline:deck@1\"");
            let fields = changed(&fields, "command", command);
            with(WINDOW, "implements = [\"streamline:deck@1\"]") + &action("go", &fields)
        };

        assert!(Manifest::parse(&deck("\"play\"")).is_ok());
        assert_refused(
            &deck("\"plya\""),
            &["the action go", "streamline:deck@1 has no command `plya`"],
        );
        assert_refused(
            &deck("\"load\""),
            &["the action go: `load` of streamline:deck@1 needs arguments, and a key gives none"],
        );
        assert_refused(
            &deck("\"play\"").replace("deck@1", "dekc@1"),
            &["the action go: this version of Streamline has no streamline:dekc@1"],
        );
    }

    fn port(name: &str, kind: &str) -> String {
        format!("\n[[ports]]\nname = \"{name}\"\nlabel = \"Port\"\ntype = \"{kind}\"\n")
    }

    #[test]
    fn a_module_with_and_one_without_a_window_can_have_ports_also_a_sidechain() {
        for manifest in [WINDOW, HEADLESS] {
            let manifest = Manifest::parse(&format!(
                "{manifest}{}{}{}",
                port("in.a", "input"),
                r#"
[[ports]]
name = "sc"
label = { en = "Listens to", nl = "Luistert naar" }
type = "sidechain"
"#,
                port("out", "output"),
            ))
            .unwrap();

            let ports: Vec<_> = manifest
                .ports
                .iter()
                .map(|port| (port.name.as_str(), port.label.in_language("nl"), port.kind))
                .collect();
            assert_eq!(
                ports,
                [
                    ("in.a", "Port", PortKind::Input),
                    ("sc", "Luistert naar", PortKind::Sidechain),
                    ("out", "Port", PortKind::Output),
                ]
            );
        }
    }

    #[test]
    fn a_port_that_is_not_one_is_refused() {
        for kind in ["audio", "Sidechain", ""] {
            assert_refused(
                &format!("{WINDOW}{}", port("sc", kind)),
                &["ports", &format!("unknown variant `{kind}`"), "`sidechain`"],
            );
        }
        for name in [
            "", "1", "in a", "in#a", "in?free", ".in", "in.", "in..a", "é",
        ] {
            assert_refused(
                &format!("{WINDOW}{}", port(name, "input")),
                &["ports", &format!("{name:?} is not the name of a port")],
            );
        }
        assert!(Manifest::parse(&format!("{WINDOW}{}", port(&"a".repeat(100), "input"))).is_ok());
        assert_refused(
            &format!("{WINDOW}{}", port(&"a".repeat(101), "input")),
            &["is not the name of a port"],
        );
        for field in ["name", "label", "type"] {
            assert_refused(
                &format!("{WINDOW}{}", without(&port("in", "input"), field)),
                &["ports", &format!("missing field `{field}`")],
            );
        }
        assert_refused(
            &format!("{WINDOW}{}gain = 1", port("in", "input")),
            &["ports", "unknown field `gain`"],
        );
    }

    #[test]
    fn two_ports_with_one_name_are_refused_also_when_they_are_of_another_kind() {
        assert_refused(
            &format!(
                "{WINDOW}{}{}",
                port("voice", "input"),
                port("voice", "sidechain")
            ),
            &["`ports` has voice twice"],
        );
    }

    #[test]
    fn a_module_has_so_many_ports_at_most() {
        let ports = |count: usize| {
            let all: String = (0..count)
                .map(|index| port(&format!("in{index}"), "input"))
                .collect();
            format!("{WINDOW}{all}")
        };
        assert!(Manifest::parse(&ports(50)).is_ok());
        assert_refused(&ports(51), &["`ports` has 51, and 50 is the most"]);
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
    fn a_field_of_a_later_host_api_is_refused_by_name() {
        assert_refused(
            &format!("{WINDOW}\n[[dsp]]\nname = \"gain\"\n"),
            &["unknown field `dsp`"],
        );
    }

    /// The author may have given a range that is too wide, and then the user reads this.
    #[test]
    fn something_unknown_may_need_a_newer_streamline() {
        let hint = "The module may need a newer version of Streamline";
        for text in [
            format!("{WINDOW}\n[[dsp]]\nname = \"gain\"\n"),
            format!("{WINDOW}resizable = true"),
            format!(
                "{WINDOW}{}",
                setting("speed").replace("\"switch\"", "\"color\"")
            ),
        ] {
            let message = refusal(&text);

            assert!(message.ends_with(hint), "{message}");
        }
        assert!(!refusal(&WINDOW.replace("1.2.0", "1.2")).contains(hint));
    }

    #[test]
    fn a_module_for_another_host_api_is_told_so_before_anything_else() {
        for range in ["^2.0.0", "^1.3", "<1.2.0", "=1.1.0", "^0.9"] {
            let manifest = WINDOW.replace("^1.0.0", range);
            let expected = Err(ManifestError::HostApi {
                needed: VersionReq::parse(range).unwrap(),
            });

            assert_eq!(Manifest::parse(&manifest), expected);
            assert_eq!(
                Manifest::parse(&format!("{manifest}\n[[dsp]]\nname = \"gain\"\n")),
                expected
            );
        }
        assert_refused(
            &WINDOW.replace("^1.0.0", "^2.0.0"),
            &["host API ^2.0.0", "1.2.0"],
        );
    }

    /// A module may say that it works with every version from some point on.
    #[test]
    fn every_range_that_holds_this_host_api_is_accepted() {
        for range in [
            "*",
            ">=1.0",
            ">=1.0.0",
            ">0.9",
            "<=2",
            ">=1.0.0, <3.0.0",
            "1",
            "1.*",
            "~1.2",
            "=1.2.0",
            "<=1",
            "<2",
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
    fn a_range_without_end_was_never_tested_with_a_later_major_host_api() {
        let never_tested = |range: &str, host_api: &str| {
            Manifest::parse(&WINDOW.replace("^1.0.0", range))
                .map(|manifest| manifest.never_tested(&host_api.parse().unwrap()))
                .unwrap()
        };
        for range in ["*", ">=1.0", ">=1.0.0", ">0.9"] {
            assert!(never_tested(range, "2.0.0"), "{range}");
            assert!(never_tested(range, "3.1.0"), "{range}");
            assert!(!never_tested(range, "1.0.0"), "{range}");
            assert!(!never_tested(range, "1.4.0"), "{range}");
        }
        // It ends, so the author counted on the versions in it.
        for range in ["^1.0", "<=2", ">=1.0.0, <3.0.0"] {
            assert!(!never_tested(range, "2.0.0"), "{range}");
        }
    }

    #[test]
    fn a_module_that_starts_at_the_new_major_host_api_counts_as_tried_with_it() {
        let second = Version::new(2, 0, 0);
        for range in [">=2.0", ">1"] {
            let manifest = Manifest::parse_for(&WINDOW.replace("^1.0.0", range), &second).unwrap();

            assert!(!manifest.never_tested(&second), "{range}");
        }
    }

    #[test]
    fn a_module_that_was_never_tested_is_told_so_when_it_is_refused() {
        let second = Version::new(2, 0, 0);
        let refused = |range: &str| {
            let text = format!(
                "{}\n[[dsp]]\nname = \"gain\"\n",
                WINDOW.replace("^1.0.0", range)
            );
            Manifest::parse_for(&text, &second).unwrap_err()
        };

        let err = refused(">=1.0");
        assert!(matches!(err, ManifestError::NeverTested { .. }), "{err:?}");
        let message = err.to_string();
        for part in ["never tested with host API 2.0.0", "unknown field `dsp`"] {
            assert!(message.contains(part), "no {part:?} in: {message}");
        }

        assert!(matches!(refused(">=2.0"), ManifestError::Invalid(_)));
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
        assert_refused(
            &with(WINDOW, r#"id = "com.alice.other""#),
            &["line 8", "duplicate key"],
        );
        assert_refused(
            &with(
                WINDOW,
                r#"requires = [{ interface = "acme:mixer@1", access = "read", access = "control" }]"#,
            ),
            &["line 8", "duplicate key"],
        );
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
    fn a_module_can_draw_a_part_of_its_settings_dialog() {
        let page = "[settingsPage]\nheight = 160\n";
        for module in [WINDOW, HEADLESS] {
            let manifest = Manifest::parse(&format!("{module}\n{page}")).unwrap();

            assert_eq!(manifest.settings_page, Some(SettingsPage { height: 160 }));
            assert_eq!(Manifest::parse(module).unwrap().settings_page, None);
        }
        for height in [39, 601] {
            assert_refused(
                &format!("{WINDOW}\n[settingsPage]\nheight = {height}\n"),
                &["`settingsPage.height`", &height.to_string(), "40 to 600"],
            );
        }
        assert_refused(&format!("{WINDOW}\n[settingsPage]\n"), &["height"]);
        assert_refused(
            &format!("{WINDOW}\n{page}width = 100\n"),
            &["unknown field `width`"],
        );
    }

    #[test]
    fn a_setting_is_in_the_form_unless_the_module_shows_it_itself() {
        let page = "\n[settingsPage]\nheight = 160\n";
        let own = format!("{WINDOW}{}form = false\n", setting("color"));

        let manifest = Manifest::parse(&format!("{own}{page}")).unwrap();

        assert!(!manifest.settings[0].in_form);
        let plain = format!("{WINDOW}{}", setting("color"));
        assert!(Manifest::parse(&plain).unwrap().settings[0].in_form);
        assert_refused(&own, &["color", "`form = false`", "`settingsPage`"]);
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
            &with_setting("\"switch\"", "\"color\""),
            &["line 15", "`color`", "`switch`"],
        );
        assert_refused(
            &with_setting("default = true", "default = 1"),
            &[
                "line 12",
                "the setting askFirst: `default` is 1, and it has to be true or false",
            ],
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

    fn with_ui(fields: &str) -> String {
        format!("{WINDOW}{fields}\n")
    }

    #[test]
    fn the_title_of_a_window_starts_with_the_name_of_the_module_unless_it_has_another_title() {
        let title = |fields: &str| {
            let manifest = Manifest::parse(&with_ui(fields)).unwrap();
            ["en", "nl", "de"]
                .map(|language| manifest.window_title().in_language(language).to_owned())
        };

        assert_eq!(title(""), ["Jingles"; 3]);
        assert_eq!(title("title = \"Player\""), ["Player"; 3]);
        assert_eq!(
            title("title = { en = \"Player\", nl = \"Speler\" }"),
            ["Player", "Speler", "Player"]
        );
    }

    #[test]
    fn a_window_can_start_with_a_name_after_its_title() {
        let name = |fields: &str| {
            let ui = Manifest::parse(&with_ui(fields)).unwrap().ui.unwrap();
            ui.window_name.map(|name| name.in_language("nl").to_owned())
        };

        assert_eq!(name(""), None);
        assert_eq!(name("windowName = \"Main\""), Some("Main".to_owned()));
        assert_eq!(
            name("windowName = { en = \"Main\", nl = \"Hoofd\" }"),
            Some("Hoofd".to_owned())
        );
    }

    #[test]
    fn the_title_and_the_name_of_a_window_are_texts_that_the_app_can_show() {
        let too_long = "a".repeat(101);
        for field in ["title", "windowName"] {
            for text in [
                "",
                "   ",
                "two\\nlines",
                "Al\\u200Bice",
                "\\u202Eecila",
                &too_long,
            ] {
                assert_refused(
                    &with_ui(&format!("{field} = \"{text}\"")),
                    &["line 11", field, "one line of 1 to 100 characters"],
                );
            }
            assert_refused(
                &with_ui(&format!("{field} = {{ nl = \"Speler\" }}")),
                &["line 11", field, "`en`"],
            );
            let longest = format!("{field} = \"{}\"", "é".repeat(100));
            assert!(Manifest::parse(&with_ui(&longest)).is_ok());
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
