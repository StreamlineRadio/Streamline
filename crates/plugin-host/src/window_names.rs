//! The names that modules give their windows, `streamline:host/window-name`. Such a name is the second part
//! of the title of a window until the user gives it one. They are kept for the next start, so that the
//! window has its title before its module runs, and a letter that it got stays its own.

use std::collections::{BTreeMap, HashMap};
use std::sync::Weak;

use serde::{Deserialize, Serialize};
use specta::Type;
use streamline_core::layouts::clean_title;
use streamline_db::{Connection, Error, Writer, module_instances, settings};
use wasmtime::component::Linker;

use crate::ModuleLifecycle;
use crate::host_api::streamline::host::window_name::NameError as NameErrorInWit;
use crate::logic::InstanceState;

const WINDOW_NAME: &str = "streamline:host/window-name@1.0.0";

/// Each key has the names of the windows of one module, as a JSON object.
const KEY_PREFIX: &str = "windowNames.";

/// How many names an instance can give before it has to wait.
pub(crate) const AT_ONCE: u32 = 10;
const MOST_TO_PICK_FROM: usize = 1000;

/// The names that a module gave its windows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WindowNames {
    /// Whether it was a singleton then. They don't count for one that isn't, or the other way round.
    pub of_singleton: bool,
    /// By the id of the window. What the logic of a singleton gives is under the id of the module, for
    /// all its windows.
    pub by_id: BTreeMap<String, String>,
}

/// What a module wants a window to be called.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum NewWindowName {
    /// An empty one takes the name off.
    Text(String),
    /// The first of these that no other window of the module has.
    FirstFreeOf(Vec<String>),
}

/// Why a window keeps the name that it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("the module has no window")]
    NoWindow,
    #[error("the other windows of the module have all of these names")]
    AllTaken,
    #[error("the module gives its window too many names")]
    Busy,
    #[error("the module is not running")]
    NotRunning,
}

impl From<NameError> for NameErrorInWit {
    fn from(error: NameError) -> Self {
        match error {
            NameError::NoWindow => NameErrorInWit::NoWindow,
            NameError::AllTaken => NameErrorInWit::AllTaken,
            NameError::Busy => NameErrorInWit::Busy,
            NameError::NotRunning => NameErrorInWit::NotRunning,
        }
    }
}

/// Without a lifecycle there are no windows, and every name is refused.
pub(crate) fn link(
    linker: &mut Linker<InstanceState>,
    lifecycle: Weak<ModuleLifecycle>,
) -> wasmtime::Result<()> {
    let name = move |state: &InstanceState, name: &NewWindowName| {
        let lifecycle = lifecycle.upgrade().ok_or(NameError::NotRunning)?;
        lifecycle.name_own_window(&state.key, name)
    };
    let name_first_free = name.clone();
    let mut host = linker.instance(WINDOW_NAME)?;
    host.func_wrap("set", move |store, (text,): (String,)| {
        let named = name(store.data(), &NewWindowName::Text(text));
        Ok((named.map(|_| ()).map_err(NameErrorInWit::from),))
    })?;
    host.func_wrap("set-first-free", move |store, (names,): (Vec<String>,)| {
        let named = name_first_free(store.data(), &NewWindowName::FirstFreeOf(names));
        Ok((named.map_err(NameErrorInWit::from),))
    })
}

/// What the window is called then. `current` is what it is called now, and `taken` are the names that
/// the other windows have.
pub(crate) fn choose(
    new: &NewWindowName,
    current: Option<&String>,
    taken: &[&String],
) -> Result<String, NameError> {
    let names = match new {
        NewWindowName::Text(text) => return Ok(one_name(text)),
        NewWindowName::FirstFreeOf(names) => names.iter().take(MOST_TO_PICK_FROM),
    };
    let names = names.map(|name| one_name(name));
    let free: Vec<_> = names
        .filter(|name| !name.is_empty() && !taken.contains(&name))
        .collect();
    let kept = current.filter(|name| free.contains(name));
    kept.or(free.first()).cloned().ok_or(NameError::AllTaken)
}

/// On one line, and then by the rules for a name that the user gives.
fn one_name(text: &str) -> String {
    let words: Vec<_> = text.split_whitespace().collect();
    clean_title(&words.join(" "))
}

/// By module id, without the windows that are in no layout any more.
pub(crate) fn load(conn: &Connection) -> Result<HashMap<String, WindowNames>, Error> {
    let mut by_module = HashMap::new();
    for (key, stored) in settings::list_with_prefix(conn, KEY_PREFIX)? {
        let module_id = &key[KEY_PREFIX.len()..];
        let Ok(mut names) = serde_json::from_str::<WindowNames>(&stored) else {
            tracing::warn!(module = module_id, "the names of windows can't be read");
            continue;
        };
        for window_id in names.by_id.keys().cloned().collect::<Vec<_>>() {
            if window_id != module_id && module_instances::layout_of(conn, &window_id)?.is_none() {
                names.by_id.remove(&window_id);
            }
        }
        by_module.insert(module_id.to_owned(), names);
    }
    Ok(by_module)
}

/// Doesn't wait for the commit: a module gives a name that is lost again when it starts.
pub(crate) fn save(writer: &Writer, module_id: &str, names: &WindowNames) {
    let key = format!("{KEY_PREFIX}{module_id}");
    let names = serde_json::to_string(names).expect("names are JSON");
    if let Err(err) = writer.write(move |conn| settings::set(conn, &key, &names)) {
        tracing::warn!(module = module_id, %err, "the name of a window is not saved");
    }
}

pub(crate) fn forget(conn: &Connection, module_id: &str) -> Result<(), Error> {
    settings::remove(conn, &format!("{KEY_PREFIX}{module_id}"))
}
