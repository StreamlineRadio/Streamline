//! Layouts: named layouts, the module windows in them and their routing, kept in SQLite.
//!
//! The active layout is also held in memory, restored when the app starts, and so is every other one
//! that was saved or active since. Window geometry changes patch that copy and are written to the
//! database once nothing has changed for [`SAVE_DEBOUNCE`], so a drag does not write on every move.
//! The database copy is the only one that survives a restart, so [`Layouts::flush`] writes every
//! change no commit covers yet at shutdown.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::mem;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use specta::Type;
use specta_typescript::Number;
use streamline_db::{Connection, Writer};
use streamline_plugin_api::without_hidden_characters;
use tokio::runtime::Handle;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use unicode_segmentation::UnicodeSegmentation;
use uuid::Uuid;

use crate::autoconnect::{AutomaticPort, Plugins};
use crate::routing::{NodeId, Routing, RoutingError};

pub use streamline_db::module_instances::ModuleInstance;

/// How long the active layout must stay unchanged before it is written to the database.
pub const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

/// The `settings` row that is there once the first run has been seen: it made the first-run
/// layout, or the profile already had a layout. It is not a `SettingKey`: nothing reads or
/// changes it but [`Layouts::create_first_run_layout`].
const FIRST_RUN_KEY: &str = "layouts.firstRun";

/// The field for the name of a window has the same limit.
const MAX_TITLE_LENGTH: usize = 100;

/// The module whose windows are decks, which get a letter as their title.
pub const DECK_MODULE_ID: &str = "streamline.deck";

/// The module whose windows are libraries.
pub const LIBRARY_MODULE_ID: &str = "streamline.library";
pub const LOCAL_OUTPUT_MODULE_ID: &str = "streamline.local-output";
pub const ENCODERS_MODULE_ID: &str = "streamline.encoders";
pub const MICROPHONE_MODULE_ID: &str = "streamline.microphone";

/// The id a built-in module has now, for the id it had in layouts of older versions. Any other id
/// is already current.
fn current_module_id(older_id: &str) -> Option<&'static str> {
    match older_id {
        "deck" => Some(DECK_MODULE_ID),
        "library" => Some(LIBRARY_MODULE_ID),
        _ => None,
    }
}

/// A layout and its module windows. Timestamps are in milliseconds since the Unix epoch, which
/// a JS number holds exactly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Layout {
    pub id: String,
    pub name: String,
    pub is_active: bool,
    #[specta(type = Number)]
    pub created_at: i64,
    #[specta(type = Number)]
    pub updated_at: i64,
    pub instances: Vec<ModuleInstance>,
    pub routing: Routing,
}

/// A layout without its module windows, as listed.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LayoutSummary {
    pub id: String,
    pub name: String,
    pub is_active: bool,
    #[specta(type = Number)]
    pub created_at: i64,
    #[specta(type = Number)]
    pub updated_at: i64,
}

/// Where a new module window goes, and how big it is.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WindowPlace {
    #[specta(type = Number)]
    pub x: f64,
    #[specta(type = Number)]
    pub y: f64,
    #[specta(type = Number)]
    pub width: f64,
    #[specta(type = Number)]
    pub height: f64,
}

/// The size of a new window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WindowSize {
    pub width: u32,
    pub height: u32,
}

/// The size of a new window of a built-in module, which shows the module whole while it is empty.
/// `None` for a module that is not built in: its manifest says it.
pub fn built_in_window_size(module_id: &str) -> Option<WindowSize> {
    let (width, height) = match module_id {
        DECK_MODULE_ID => (480, 208),
        LIBRARY_MODULE_ID => (472, 608),
        LOCAL_OUTPUT_MODULE_ID => (480, 168),
        ENCODERS_MODULE_ID => (480, 200),
        MICROPHONE_MODULE_ID => (320, 368),
        _ => return None,
    };
    Some(WindowSize { width, height })
}

/// The fields of a module window to change. A field left out stays as it is.
#[derive(Debug, Default, Clone, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InstancePatch {
    #[specta(type = Option<Number>)]
    pub x: Option<f64>,
    #[specta(type = Option<Number>)]
    pub y: Option<f64>,
    #[specta(type = Option<Number>)]
    pub width: Option<f64>,
    #[specta(type = Option<Number>)]
    pub height: Option<f64>,
    pub z_index: Option<i32>,
    pub minimized: Option<bool>,
    pub settings_json: Option<String>,
}

#[derive(Debug, PartialEq, thiserror::Error, Serialize, Type)]
#[serde(tag = "kind", content = "message", rename_all = "camelCase")]
pub enum LayoutError {
    #[error("layout {0} not found")]
    NotFound(String),
    #[error("not a layout: {0}")]
    InvalidJson(String),
    /// Instance ids are unique across all layouts, so a copy needs new ones.
    #[error("module window id {0} is used twice or by another layout")]
    InstanceIdTaken(String),
    #[error("the routing of the layout can't be used: {0}")]
    InvalidRouting(String),
    #[error("the database failed: {0}")]
    Db(String),
}

impl From<streamline_db::Error> for LayoutError {
    fn from(err: streamline_db::Error) -> Self {
        LayoutError::Db(err.to_string())
    }
}

impl From<RoutingError> for LayoutError {
    fn from(err: RoutingError) -> Self {
        LayoutError::InvalidRouting(err.to_string())
    }
}

impl Layout {
    /// Reads a layout export and gives the layout and every module window a new id, so the copy
    /// can be saved next to the original. Ids of module windows in their settings, such as the
    /// decks a queue follows, and in the routing become the new ids. An export of an older version
    /// gets the module ids of now, and without a routing the connections that the app makes. It is
    /// inactive, and made now. The caller saves it.
    pub fn import(json: &str) -> Result<Layout, LayoutError> {
        let invalid = |err: serde_json::Error| LayoutError::InvalidJson(err.to_string());
        let mut exported: Value = serde_json::from_str(json).map_err(invalid)?;
        if let Some(fields) = exported.as_object_mut() {
            let routing = fields.entry("routing");
            routing.or_insert_with(|| json!(Routing::default()));
        }
        let mut layout: Layout = serde_json::from_value(exported).map_err(invalid)?;
        let now = now_millis();
        layout.id = new_id();
        layout.is_active = false;
        layout.created_at = now;
        layout.updated_at = now;
        let mut new_id_by_old_id = HashMap::new();
        for instance in &mut layout.instances {
            let old_id = mem::replace(&mut instance.id, new_id());
            new_id_by_old_id.insert(old_id, instance.id.clone());
            if let Some(module_id) = current_module_id(&instance.module_id) {
                module_id.clone_into(&mut instance.module_id);
            }
        }
        for instance in &mut layout.instances {
            replace_instance_ids(&mut instance.settings_json, &new_id_by_old_id);
        }
        layout
            .routing
            .replace_window_ids(|old_id| new_id_by_old_id.get(old_id).cloned());
        // What the app connected of the plugins stays: saving goes by the ports that they have here.
        layout
            .routing
            .settle(&layout.instances, &Plugins::default(), &[]);
        layout.routing.check()?;
        Ok(layout)
    }

    /// A Deck, the Library, the Local Output and the Encoders, laid out for a workspace of
    /// 1000 by 640 pixels and up: the Deck above the Local Output and the Encoders on the left,
    /// the Library as tall as them on the right. The windows are made with no title, so they show
    /// the name of their module in the language of the app; saving gives the Deck its letter.
    /// Active, and made now. The caller saves it.
    fn first_run(layout_name: &str) -> Layout {
        let mut layout = Layout::empty(layout_name);
        for (module_id, x, y) in [
            (DECK_MODULE_ID, 16.0, 16.0),
            (LIBRARY_MODULE_ID, 512.0, 16.0),
            (LOCAL_OUTPUT_MODULE_ID, 16.0, 240.0),
            (ENCODERS_MODULE_ID, 16.0, 424.0),
        ] {
            let size = built_in_window_size(module_id).expect("the module is built in");
            let place = WindowPlace {
                x,
                y,
                width: size.width.into(),
                height: size.height.into(),
            };
            layout.put_on_top(module_id, place);
        }
        layout
    }

    /// Active, and made now.
    fn empty(layout_name: &str) -> Layout {
        let now = now_millis();
        Layout {
            id: new_id(),
            name: layout_name.to_owned(),
            is_active: true,
            created_at: now,
            updated_at: now,
            instances: Vec::new(),
            routing: Routing::default(),
        }
    }

    /// Adds a window with no title in front of the others.
    fn put_on_top(&mut self, module_id: &str, place: WindowPlace) {
        let front = self.instances.iter().map(|instance| instance.z_index).max();
        self.instances.push(ModuleInstance {
            id: new_id(),
            module_id: module_id.to_owned(),
            title: String::new(),
            x: place.x,
            y: place.y,
            width: place.width,
            height: place.height,
            z_index: front.unwrap_or(0).saturating_add(1),
            minimized: false,
            settings_json: "{}".to_owned(),
        });
    }

    /// Fills in what the app decides of a layout: the letters of the decks, and the connections
    /// that the user didn't make by hand. Gives the ports of those. A second time changes nothing.
    fn settle(&mut self, around: &Surroundings) -> Vec<AutomaticPort> {
        letter_decks(&mut self.instances);
        let (plugins, encoder_inputs) = (&around.plugins, &around.encoder_inputs);
        self.routing
            .settle(&self.instances, plugins, encoder_inputs)
    }

    fn instance_mut(&mut self, instance_id: &str) -> Option<&mut ModuleInstance> {
        self.instances
            .iter_mut()
            .find(|instance| instance.id == instance_id)
    }

    fn row(&self) -> streamline_db::layouts::Layout {
        streamline_db::layouts::Layout {
            id: self.id.clone(),
            name: self.name.clone(),
            is_active: self.is_active,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }

    fn from_rows(
        row: streamline_db::layouts::Layout,
        instances: Vec<ModuleInstance>,
        routing: Routing,
    ) -> Layout {
        Layout {
            id: row.id,
            name: row.name,
            is_active: row.is_active,
            created_at: row.created_at,
            updated_at: row.updated_at,
            instances,
            routing,
        }
    }
}

impl InstancePatch {
    fn apply(&self, instance: &mut ModuleInstance) {
        if let Some(settings_json) = &self.settings_json {
            instance.settings_json.clone_from(settings_json);
        }
        instance.x = self.x.unwrap_or(instance.x);
        instance.y = self.y.unwrap_or(instance.y);
        instance.width = self.width.unwrap_or(instance.width);
        instance.height = self.height.unwrap_or(instance.height);
        instance.z_index = self.z_index.unwrap_or(instance.z_index);
        instance.minimized = self.minimized.unwrap_or(instance.minimized);
    }
}

/// The layouts of this app. Cheap to clone: every clone shares the same state.
#[derive(Clone)]
pub struct Layouts {
    inner: Arc<Inner>,
}

struct Inner {
    db_writer: Arc<Writer>,
    db_reader: Mutex<Connection>,
    runtime: Handle,
    debounce: Duration,
    /// Held during a save, before `state`: one that fails has to know what was there before it.
    saving: Mutex<()>,
    state: Mutex<State>,
}

/// What the app connects by beside the layout itself. It is the same for every layout.
#[derive(Clone, Default)]
struct Surroundings {
    /// Whose ports the app connects.
    plugins: Arc<Plugins>,
    /// The nodes that an encoder hears.
    encoder_inputs: Arc<[NodeId]>,
}

#[derive(Default)]
struct State {
    /// The active layout, and every other one that was saved or active since the start. The windows of
    /// a layout stay on screen for a while after another one took over, and what the user does in them
    /// counts.
    layouts: BTreeMap<String, InMemory>,
    around: Surroundings,
    save_timer: Option<JoinHandle<()>>,
    /// Counts the changes to the layouts and the writes. A write covers every change with a lower
    /// number.
    revision: u64,
    /// The last write that was committed.
    saved_revision: u64,
    /// Counts the timers started and cancelled, so a timer that already woke can tell it was
    /// cancelled.
    timer_generation: u64,
}

/// A layout that may be ahead of the database.
struct InMemory {
    layout: Layout,
    /// The one of its last change.
    revision: u64,
}

impl State {
    fn active(&self) -> Option<&Layout> {
        let mut layouts = self.layouts.values().map(|in_memory| &in_memory.layout);
        layouts.find(|layout| layout.is_active)
    }

    /// The last thing that is known of this layout, when it is in memory.
    fn layout(&self, id: &str) -> Option<Layout> {
        let in_memory = self.layouts.get(id)?;
        Some(in_memory.layout.clone())
    }

    /// Returns what it takes the place of.
    fn put(&mut self, layout: Layout, revision: u64) -> Option<InMemory> {
        let in_memory = InMemory { layout, revision };
        self.layouts.insert(in_memory.layout.id.clone(), in_memory)
    }

    /// Makes this layout the active one, and no other.
    fn activate(&mut self, id: Option<&str>) {
        for (other_id, in_memory) in &mut self.layouts {
            in_memory.layout.is_active = id == Some(other_id);
        }
    }

    fn unsaved(&self) -> impl Iterator<Item = &Layout> {
        let layouts = self.layouts.values();
        let unsaved = layouts.filter(|in_memory| in_memory.revision > self.saved_revision);
        unsaved.map(|in_memory| &in_memory.layout)
    }

    fn is_dirty(&self) -> bool {
        self.unsaved().next().is_some()
    }

    fn cancel_timer(&mut self) {
        self.timer_generation += 1;
        if let Some(waiting) = self.save_timer.take() {
            waiting.abort();
        }
    }
}

type Committed = oneshot::Receiver<Result<(), streamline_db::Error>>;

impl Layouts {
    /// Loads the active layout. `db_reader` is a connection of its own; writes go through
    /// `db_writer`. Saves of changes wait `debounce` on `runtime`.
    pub fn open(
        db_writer: Arc<Writer>,
        mut db_reader: Connection,
        runtime: Handle,
        debounce: Duration,
    ) -> Result<Layouts, LayoutError> {
        let active = match streamline_db::layouts::list(&db_reader)?
            .into_iter()
            .find(|row| row.is_active)
        {
            Some(row) => read(&mut db_reader, &row.id, &Surroundings::default())?,
            None => None,
        };
        let mut state = State::default();
        if let Some(active) = active {
            state.put(active, 0);
        }
        Ok(Layouts {
            inner: Arc::new(Inner {
                db_writer,
                db_reader: Mutex::new(db_reader),
                runtime,
                debounce,
                saving: Mutex::default(),
                state: Mutex::new(state),
            }),
        })
    }

    /// Makes the first-run layout the active one when this profile has never seen a first run
    /// and has no layout. True when it did. Without that row, a profile whose layouts are all
    /// gone would get the layout again at the next start, so it is written even when the profile
    /// already has a layout, which stays as it is.
    pub fn create_first_run_layout(&self, layout_name: &str) -> Result<bool, LayoutError> {
        if streamline_db::settings::get(&lock(&self.inner.db_reader), FIRST_RUN_KEY)?.is_some() {
            return Ok(false);
        }
        let is_fresh = self.list()?.is_empty();
        if is_fresh {
            self.save(Layout::first_run(layout_name))?;
        }
        let committed = self
            .inner
            .db_writer
            .write(|conn| streamline_db::settings::set(conn, FIRST_RUN_KEY, "1"))?;
        committed_result(committed.blocking_recv())?;
        Ok(is_fresh)
    }

    pub fn list(&self) -> Result<Vec<LayoutSummary>, LayoutError> {
        let rows = streamline_db::layouts::list(&lock(&self.inner.db_reader))?;
        Ok(rows
            .into_iter()
            .map(|row| LayoutSummary {
                id: row.id,
                name: row.name,
                is_active: row.is_active,
                created_at: row.created_at,
                updated_at: row.updated_at,
            })
            .collect())
    }

    /// The layout with this id and its module windows. The copy in memory goes first, which may be
    /// ahead of the database.
    pub fn load(&self, id: &str) -> Result<Option<Layout>, LayoutError> {
        let (in_memory, around) = {
            let state = lock(&self.inner.state);
            (state.layout(id), state.around.clone())
        };
        let Some(mut layout) = in_memory else {
            return read(&mut lock(&self.inner.db_reader), id, &around);
        };
        layout.settle(&around);
        Ok(Some(layout))
    }

    pub fn active(&self) -> Option<Layout> {
        lock(&self.inner.state).active().cloned()
    }

    /// The module of a window, in whatever layout it is.
    pub fn module_of(&self, instance_id: &str) -> Result<Option<String>, LayoutError> {
        let active = self.active();
        let windows = active.iter().flat_map(|layout| &layout.instances);
        let mut windows = windows.filter(|window| window.id == instance_id);
        if let Some(window) = windows.next() {
            return Ok(Some(window.module_id.clone()));
        }
        let db_reader = lock(&self.inner.db_reader);
        let stored = streamline_db::module_instances::module_of(&db_reader, instance_id)?;
        Ok(stored)
    }

    /// The settings of every window of a module, in all layouts, also what isn't saved yet.
    pub fn settings_of(&self, module_id: &str) -> Result<Vec<String>, LayoutError> {
        let windows = self.windows_of(module_id)?.into_iter();
        Ok(windows.map(|(_, window)| window.settings_json).collect())
    }

    /// Every window of a module with the id of its layout, in all layouts, also what isn't saved yet.
    /// Those of one layout come after each other, in its order.
    pub fn windows_of(
        &self,
        module_id: &str,
    ) -> Result<Vec<(String, ModuleInstance)>, LayoutError> {
        // Before the ones in memory: a layout that is saved right now is in one of the two.
        let stored =
            streamline_db::module_instances::of_module(&lock(&self.inner.db_reader), module_id)?;
        let state = lock(&self.inner.state);
        let in_memory = state.layouts.iter().flat_map(|(layout_id, it)| {
            let windows = it.layout.instances.iter();
            windows.map(|window| (layout_id.clone(), window.clone()))
        });
        let in_memory = in_memory.filter(|(_, window)| window.module_id == module_id);
        let others = stored.into_iter();
        let others = others.filter(|(layout_id, _)| !state.layouts.contains_key(layout_id));
        Ok(in_memory.chain(others).collect())
    }

    /// The active layout, with the ports that the app connects in it.
    pub fn active_with_ports(&self) -> Option<(Layout, Vec<AutomaticPort>)> {
        let (mut layout, around) = {
            let state = lock(&self.inner.state);
            (state.active()?.clone(), state.around.clone())
        };
        let ports = layout.settle(&around);
        Some((layout, ports))
    }

    /// Connects by what these plugins ask for from now on. Until the first time nothing is known of
    /// the plugins, and what was connected to them stays. True when the active layout has other
    /// connections or waiting ports by that. A save is scheduled for other connections only.
    pub fn set_plugins(&self, plugins: Arc<Plugins>) -> bool {
        self.connect_by(|around| around.plugins = plugins)
    }

    /// Keeps what these nodes hear off the monitor from now on, as far as the app connects it: an
    /// encoder hears them. Gives the same as `set_plugins`.
    pub fn set_encoder_inputs(&self, nodes: Vec<NodeId>) -> bool {
        self.connect_by(|around| around.encoder_inputs = nodes.into())
    }

    fn connect_by(&self, change: impl FnOnce(&mut Surroundings)) -> bool {
        let before = {
            let mut state = lock(&self.inner.state);
            let before = state.around.clone();
            change(&mut state.around);
            before
        };
        loop {
            let (active, around, revision) = {
                let state = lock(&self.inner.state);
                let Some(active) = state.active().cloned() else {
                    return false;
                };
                (active, state.around.clone(), state.revision)
            };
            // Not under the lock: many ports take a while, and a window that opens would wait for it.
            let mut settled = active.clone();
            let ports_before = settled.settle(&before);
            let ports = settled.settle(&around);
            if has_same_edges(&settled.routing, &active.routing) {
                return ports != ports_before;
            }
            let mut state = lock(&self.inner.state);
            if state.revision == revision {
                self.change(&mut state, |layout| {
                    let is_settled = layout.id == settled.id;
                    is_settled.then(|| layout.routing.clone_from(&settled.routing))
                });
                return true;
            }
        }
    }

    /// Writes the layout and replaces its module windows, and waits for the commit. The host
    /// sets `updated_at` and keeps the `created_at` of the stored layout. A layout whose module
    /// windows share an id, or use the id of a window in another layout, is refused: those ids
    /// are unique across all layouts. So is one whose routing the engine can't play, such as one
    /// with a loop. A Deck window without a title is saved with a letter.
    ///
    /// The layout counts in memory as soon as the write is queued, an active one as the active one, so
    /// changes made while it commits land on it. The same write has the changes that the other layouts
    /// were still waiting to save. If it fails, the layout that was active before is so again, and what
    /// changed in the meantime stays.
    pub fn save(&self, mut layout: Layout) -> Result<(), LayoutError> {
        let _saving = lock(&self.inner.saving);
        if let Some(created_at) = self.inner.check_before_save(&layout)? {
            layout.created_at = created_at;
        }
        self.save_in(lock(&self.inner.state), layout)
    }

    /// Has the layout with this id take over as the active one, as it is now, and waits for the commit
    /// like `save`. Nothing changes when it is the active one already.
    pub fn switch_to(&self, id: &str) -> Result<(), LayoutError> {
        let _saving = lock(&self.inner.saving);
        if self.active().is_some_and(|active| active.id == id) {
            return Ok(());
        }
        let loaded = self.load(id)?;
        let loaded = loaded.ok_or_else(|| LayoutError::NotFound(id.to_owned()))?;
        let state = lock(&self.inner.state);
        // One of its windows can have changed since.
        let layout = state.layout(id).unwrap_or(loaded);
        let layout = Layout {
            is_active: true,
            ..layout
        };
        self.save_in(state, layout)
    }

    /// The part of `save` after its checks.
    fn save_in(
        &self,
        mut state: MutexGuard<'_, State>,
        mut layout: Layout,
    ) -> Result<(), LayoutError> {
        layout.settle(&state.around);
        layout.routing.check()?;
        layout.updated_at = now_millis();
        let id = layout.id.clone();
        let active_before = state.active().map(|active| active.id.clone());
        if layout.is_active {
            state.activate(None);
        }
        state.cancel_timer();
        state.revision += 1;
        let put_revision = state.revision;
        let replaced = state.put(layout, put_revision);
        let queued = self.inner.queue_unsaved(&mut state);
        let revision = state.revision;
        drop(state);
        let saved = match queued {
            Ok(committed) => committed_result(committed.blocking_recv()),
            Err(err) => Err(err.into()),
        };
        if saved.is_ok() {
            self.inner.mark_saved(revision);
            return saved;
        }
        let mut state = lock(&self.inner.state);
        if state.layouts[&id].revision == put_revision {
            match replaced {
                Some(replaced) => state.layouts.insert(id, replaced),
                None => state.layouts.remove(&id),
            };
        }
        state.activate(active_before.as_deref());
        if state.revision != revision {
            // Another write can have taken the refused layout along, and still commit.
            state.revision += 1;
            let revision = state.revision;
            for in_memory in state.layouts.values_mut() {
                in_memory.revision = revision;
            }
        }
        if state.is_dirty() {
            self.schedule_save(&mut state);
        }
        saved
    }

    /// Changes one module window and schedules a save. Does nothing when no layout in memory has it. True
    /// when the active layout has other connections by that: the user can choose one in the settings of a
    /// window.
    pub fn update_instance(&self, instance_id: &str, patch: InstancePatch) -> bool {
        let mut state = lock(&self.inner.state);
        let around = state.around.clone();
        let has_others = self.change(&mut state, |layout| {
            patch.apply(layout.instance_mut(instance_id)?);
            if patch.settings_json.is_none() {
                return Some(false);
            }
            let before = layout.routing.clone();
            layout.settle(&around);
            Some(layout.is_active && !has_same_edges(&before, &layout.routing))
        });
        has_others == Some(true)
    }

    /// Keeps one value in the settings of a module window, for the host, and schedules a save. Does
    /// nothing when no layout in memory has the window.
    pub fn keep_setting(&self, instance_id: &str, key: &str, value: Value) {
        self.change(&mut lock(&self.inner.state), |layout| {
            let instance = layout.instance_mut(instance_id)?;
            let settings = serde_json::from_str(&instance.settings_json);
            let mut settings: Map<String, Value> = settings.unwrap_or_default();
            settings.insert(key.to_owned(), value.clone());
            instance.settings_json = Value::Object(settings).to_string();
            Some(())
        });
    }

    /// Adds an empty window of a module to the active layout, in front of the others, and schedules
    /// a save. A Deck gets its letter. Without an active layout, which is how a profile starts whose
    /// layouts are all gone, it makes one named `layout_name`.
    pub fn add_instance(
        &self,
        module_id: &str,
        place: WindowPlace,
        layout_name: &str,
    ) -> ModuleInstance {
        let mut state = lock(&self.inner.state);
        if state.active().is_none() {
            state.put(Layout::empty(layout_name), 0);
        }
        let around = state.around.clone();
        self.change(&mut state, |layout| {
            if !layout.is_active {
                return None;
            }
            layout.put_on_top(module_id, place);
            layout.settle(&around);
            layout.instances.last().cloned()
        })
        .expect("the layout has the new window")
    }

    /// Gives a window another title, as [`clean_title`] leaves it, and schedules a save. An empty one
    /// takes the title off, and a Deck then gets a letter again. Returns the title the window has now,
    /// or `None` when no layout in memory has it.
    pub fn rename_instance(&self, instance_id: &str, title: &str) -> Option<String> {
        self.change(&mut lock(&self.inner.state), |layout| {
            layout.instance_mut(instance_id)?.title = clean_title(title);
            letter_decks(&mut layout.instances);
            Some(layout.instance_mut(instance_id)?.title.clone())
        })
    }

    /// Takes a window out of its layout, with its settings and its connections, and schedules a save.
    /// Does nothing when no layout in memory has it.
    pub fn remove_instance(&self, instance_id: &str) {
        let mut state = lock(&self.inner.state);
        let around = state.around.clone();
        self.change(&mut state, |layout| {
            layout.instance_mut(instance_id)?;
            layout
                .instances
                .retain(|instance| instance.id != instance_id);
            layout.settle(&around);
            Some(())
        });
    }

    /// Changes the one layout in memory that `change` gives something for, and schedules a save.
    fn change<T>(
        &self,
        state: &mut State,
        mut change: impl FnMut(&mut Layout) -> Option<T>,
    ) -> Option<T> {
        let revision = state.revision + 1;
        let changed = state.layouts.values_mut().find_map(|in_memory| {
            let changed = change(&mut in_memory.layout)?;
            in_memory.layout.updated_at = now_millis();
            in_memory.revision = revision;
            Some(changed)
        })?;
        state.revision = revision;
        self.schedule_save(state);
        Some(changed)
    }

    /// Saves what is unsaved once the debounce has passed, counted from now.
    fn schedule_save(&self, state: &mut State) {
        state.cancel_timer();
        let generation = state.timer_generation;
        let inner = Arc::clone(&self.inner);
        state.save_timer = Some(self.inner.runtime.spawn(async move {
            tokio::time::sleep(inner.debounce).await;
            if let Err(err) = inner.save_unsaved(generation).await {
                tracing::warn!(%err, "cannot save the layouts");
            }
        }));
    }

    /// Takes the settings off every window of the module in every layout in memory, as the database
    /// has already done for all layouts.
    pub fn forget_settings(&self, module_id: &str) {
        let instance_ids: Vec<String> = {
            let state = lock(&self.inner.state);
            let layouts = state.layouts.values();
            let instances = layouts.flat_map(|in_memory| &in_memory.layout.instances);
            let of_module = instances.filter(|instance| instance.module_id == module_id);
            of_module.map(|instance| instance.id.clone()).collect()
        };
        for instance_id in instance_ids {
            let patch = InstancePatch {
                settings_json: Some("{}".to_owned()),
                ..InstancePatch::default()
            };
            self.update_instance(&instance_id, patch);
        }
    }

    /// The layout as pretty-printed JSON, including its module windows.
    pub fn export(&self, id: &str) -> Result<String, LayoutError> {
        let layout = self
            .load(id)?
            .ok_or_else(|| LayoutError::NotFound(id.to_owned()))?;
        Ok(serde_json::to_string_pretty(&layout).expect("a layout is valid JSON"))
    }

    /// Writes every change that no commit covers yet: one still waiting out its debounce, or
    /// one whose write failed. Waits for the commit, and for room in a full writer queue.
    pub fn flush(&self) {
        loop {
            let (queued, revision) = {
                let mut state = lock(&self.inner.state);
                state.cancel_timer();
                if !state.is_dirty() {
                    return;
                }
                (self.inner.queue_unsaved(&mut state), state.revision)
            };
            let saved = match queued {
                Err(streamline_db::Error::WriterFull) => {
                    thread::sleep(Duration::from_millis(10));
                    continue;
                }
                Err(err) => Err(err.into()),
                Ok(committed) => committed_result(committed.blocking_recv()),
            };
            return match saved {
                Ok(()) => self.inner.mark_saved(revision),
                Err(err) => tracing::warn!(%err, "cannot save the layouts"),
            };
        }
    }
}

impl Inner {
    /// Writes the unsaved layouts, unless the timer that asks for it was cancelled. A refused or
    /// failed write leaves them unsaved: the next change, or the flush at shutdown, writes them
    /// again.
    async fn save_unsaved(&self, generation: u64) -> Result<(), LayoutError> {
        let (queued, revision) = {
            let mut state = lock(&self.state);
            if state.timer_generation != generation {
                return Ok(());
            }
            (self.queue_unsaved(&mut state), state.revision)
        };
        committed_result(queued?.await)?;
        self.mark_saved(revision);
        Ok(())
    }

    fn mark_saved(&self, revision: u64) {
        let mut state = lock(&self.state);
        state.saved_revision = state.saved_revision.max(revision);
    }

    /// Refuses module windows that share an id, or use the id of a window in another layout.
    /// Returns the `created_at` the layout has in the database, if it was saved before.
    fn check_before_save(&self, layout: &Layout) -> Result<Option<i64>, LayoutError> {
        let mut reader = lock(&self.db_reader);
        let transaction = reader.transaction().map_err(streamline_db::Error::from)?;
        let mut seen = HashSet::new();
        for instance in &layout.instances {
            let owner = streamline_db::module_instances::layout_of(&transaction, &instance.id)?;
            if !seen.insert(&instance.id) || owner.is_some_and(|owner| owner != layout.id) {
                return Err(LayoutError::InstanceIdTaken(instance.id.clone()));
            }
        }
        Ok(streamline_db::layouts::get(&transaction, &layout.id)?.map(|row| row.created_at))
    }

    /// Queues one write of every layout with a change that no commit covers yet, and returns at once.
    /// Callers hold the state lock while they queue, so writes reach the writer in the order the state
    /// changed. It covers everything up to the revision that the state has then.
    fn queue_unsaved(&self, state: &mut State) -> Result<Committed, streamline_db::Error> {
        state.revision += 1;
        let unsaved: Vec<_> = state.unsaved().cloned().collect();
        self.db_writer.write(move |conn| {
            unsaved.iter().try_for_each(|layout| {
                streamline_db::layouts::save(conn, &layout.row())?;
                streamline_db::module_instances::replace(conn, &layout.id, &layout.instances)?;
                streamline_db::routing::replace(conn, &layout.id, &layout.routing.rows())
            })
        })
    }
}

fn committed_result(
    received: Result<Result<(), streamline_db::Error>, oneshot::error::RecvError>,
) -> Result<(), LayoutError> {
    Ok(received.map_err(|_| streamline_db::Error::WriterStopped)??)
}

/// Whether the connections are the same ones, in whatever order.
fn has_same_edges(one: &Routing, other: &Routing) -> bool {
    let [one, other] = [one, other].map(|routing| routing.edges.iter().collect::<HashSet<_>>());
    one == other
}

/// A layout, its module windows and its routing, read in one transaction so they belong together. A
/// Deck window stored without a title, as an older version left it, reads with a letter, and a
/// layout stored without a routing with the connections that the app makes.
fn read(
    conn: &mut Connection,
    id: &str,
    around: &Surroundings,
) -> Result<Option<Layout>, LayoutError> {
    let transaction = conn.transaction().map_err(streamline_db::Error::from)?;
    let Some(row) = streamline_db::layouts::get(&transaction, id)? else {
        return Ok(None);
    };
    let instances = streamline_db::module_instances::list(&transaction, id)?;
    let routing = Routing::from_rows(streamline_db::routing::get(&transaction, id)?);
    let mut layout = Layout::from_rows(row, instances, routing);
    layout.settle(around);
    if let Err(err) = layout.routing.check() {
        tracing::warn!(%err, layout = layout.name, "the stored routing can't be used");
        layout.routing = Routing::default();
        layout.settle(around);
    }
    Ok(Some(layout))
}

fn new_id() -> String {
    Uuid::new_v4().to_string()
}

/// What the user sees of a title, without the spaces around it, up to the last whole character that
/// fits. One such as an emoji of a family is several to the computer.
fn clean_title(title: &str) -> String {
    let mut length = 0;
    let cut: String = without_hidden_characters(title)
        .trim()
        .graphemes(true)
        .take_while(|character| {
            length += character.chars().count();
            length <= MAX_TITLE_LENGTH
        })
        .collect();
    cut.trim_end().to_owned()
}

/// Gives every Deck window without a title the first letter that no other Deck window among these
/// windows of a layout has as its title, in their order. A save does that too.
pub fn letter_decks(instances: &mut [ModuleInstance]) {
    let is_deck = |instance: &ModuleInstance| instance.module_id == DECK_MODULE_ID;
    let decks = instances.iter().filter(|instance| is_deck(instance));
    let deck_titles: HashSet<String> = decks.map(|deck| deck.title.clone()).collect();
    let mut free_letters = (1..)
        .map(deck_letter)
        .filter(|letter| !deck_titles.contains(letter));
    for deck in instances
        .iter_mut()
        .filter(|instance| is_deck(instance) && instance.title.is_empty())
    {
        deck.title = free_letters.next().expect("the letters never run out");
    }
}

/// The title of the `number`th Deck window of a layout that has no titles: A to Z, then AA, AB and
/// so on, as the columns of a spreadsheet are named. 1 is A.
pub fn deck_letter(mut number: usize) -> String {
    let mut letters = String::new();
    while number > 0 {
        number -= 1;
        letters.insert(0, char::from(b'A' + (number % 26) as u8));
        number /= 26;
    }
    letters
}

/// Settings may hold the id of another window of the layout, such as the decks a queue follows.
/// Replaces every string in them that is an old id with its new one, wherever it sits. Settings
/// that are not JSON, or hold no such id, stay as they are.
fn replace_instance_ids(settings_json: &mut String, new_id_by_old_id: &HashMap<String, String>) {
    let Ok(mut settings) = serde_json::from_str::<Value>(settings_json) else {
        return;
    };
    if replace_in_value(&mut settings, new_id_by_old_id) {
        *settings_json = settings.to_string();
    }
}

/// Whether anything was replaced.
fn replace_in_value(value: &mut Value, new_id_by_old_id: &HashMap<String, String>) -> bool {
    let mut replaced = false;
    match value {
        Value::String(text) => {
            if let Some(new_id) = new_id_by_old_id.get(text.as_str()) {
                text.clone_from(new_id);
                replaced = true;
            }
        }
        Value::Array(items) => {
            for item in items {
                replaced |= replace_in_value(item, new_id_by_old_id);
            }
        }
        Value::Object(fields) => {
            for field in fields.values_mut() {
                replaced |= replace_in_value(field, new_id_by_old_id);
            }
        }
        _ => {}
    }
    replaced
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::mpsc;
    use std::time::Instant;

    use streamline_db::{layouts, module_instances};
    use streamline_plugin_api::{Connect, HostNode, PortKind};
    use tempfile::TempDir;

    use super::*;
    use crate::autoconnect::{self, PluginPort, PluginPorts};
    use crate::routing::{self, Edge, Endpoint, NodeId, Origin, TargetKind};

    /// A database on disk with the writer in front of it, and a runtime for the debounce.
    struct Fixture {
        _dir: TempDir,
        path: PathBuf,
        db_writer: Arc<Writer>,
        runtime: tokio::runtime::Runtime,
    }

    impl Fixture {
        fn new(runtime: tokio::runtime::Runtime) -> Self {
            Fixture::with_database(runtime, |path| streamline_db::open(path).unwrap())
        }

        fn with_database(
            runtime: tokio::runtime::Runtime,
            open: impl FnOnce(&Path) -> streamline_db::Connection,
        ) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("streamline.db");
            let db_writer = Arc::new(Writer::spawn(open(&path)));
            Fixture {
                _dir: dir,
                path,
                db_writer,
                runtime,
            }
        }

        fn open(&self, debounce: Duration) -> Layouts {
            Layouts::open(
                Arc::clone(&self.db_writer),
                streamline_db::open(&self.path).unwrap(),
                self.runtime.handle().clone(),
                debounce,
            )
            .unwrap()
        }

        /// What the database holds for this layout, read on a connection of its own.
        fn stored(&self, id: &str) -> Option<(Vec<ModuleInstance>, i64)> {
            let conn = streamline_db::open(&self.path).unwrap();
            let layout = layouts::get(&conn, id).unwrap()?;
            Some((
                module_instances::list(&conn, id).unwrap(),
                layout.updated_at,
            ))
        }

        /// Holds the writer inside a write until the returned sender is dropped or sent to.
        fn stall_writer(&self) -> mpsc::Sender<()> {
            let (started, release) = self.queue_stall("");
            started.recv().unwrap();
            release
        }

        /// Queues a write that runs `sql` and then holds the writer, like `stall_writer`, but
        /// returns at once. The receiver gets a message when the writer is inside it.
        fn queue_stall(&self, sql: &'static str) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
            let (started, wait_for_start) = mpsc::channel();
            let (release, wait_for_release) = mpsc::channel::<()>();
            self.db_writer
                .write(move |conn| {
                    conn.execute_batch(sql)?;
                    let _ = started.send(());
                    let _ = wait_for_release.recv();
                    Ok(())
                })
                .unwrap();
            (wait_for_start, release)
        }

        /// Runs SQL on the writer, like a write of another part of the app would.
        fn run_sql(&self, sql: &'static str) {
            self.db_writer
                .write(move |conn| Ok(conn.execute_batch(sql)?))
                .unwrap()
                .blocking_recv()
                .unwrap()
                .unwrap();
        }

        /// Writes the layout just as it is, as a version without deck letters or a routing left it.
        fn write_as_it_is(&self, layout: &Layout) {
            let row = layout.row();
            let instances = layout.instances.clone();
            let routing = layout.routing.rows();
            self.db_writer
                .write(move |conn| {
                    layouts::save(conn, &row)?;
                    module_instances::replace(conn, &row.id, &instances)?;
                    streamline_db::routing::replace(conn, &row.id, &routing)
                })
                .unwrap()
                .blocking_recv()
                .unwrap()
                .unwrap();
        }

        fn stored_routing(&self, id: &str) -> Routing {
            let conn = streamline_db::open(&self.path).unwrap();
            Routing::from_rows(streamline_db::routing::get(&conn, id).unwrap())
        }

        fn stored_titles(&self, id: &str) -> Vec<String> {
            titles(&self.stored(id).unwrap().0)
        }

        fn stored_instance(&self, layout_id: &str, instance_id: &str) -> Option<ModuleInstance> {
            let (instances, _) = self.stored(layout_id)?;
            instances
                .into_iter()
                .find(|instance| instance.id == instance_id)
        }
    }

    fn running() -> Fixture {
        Fixture::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap(),
        )
    }

    /// Time only moves when the test advances it.
    fn paused() -> Fixture {
        Fixture::new(
            tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .start_paused(true)
                .build()
                .unwrap(),
        )
    }

    fn instance(id: &str, module_id: &str, title: &str) -> ModuleInstance {
        ModuleInstance {
            id: id.to_string(),
            module_id: module_id.to_string(),
            title: title.to_string(),
            x: 10.0,
            y: 20.0,
            width: 400.0,
            height: 300.0,
            z_index: 1,
            minimized: false,
            settings_json: "{}".to_string(),
        }
    }

    fn layout(id: &str, is_active: bool) -> Layout {
        Layout {
            id: id.to_string(),
            name: "Main".to_string(),
            is_active,
            created_at: 1000,
            updated_at: 1000,
            instances: vec![instance(&format!("{id}-deck"), DECK_MODULE_ID, "A")],
            routing: Routing::default(),
        }
    }

    /// A layout with a Deck window for every title, in this order.
    fn deck_layout(id: &str, is_active: bool, deck_titles: &[&str]) -> Layout {
        let mut layout = layout(id, is_active);
        layout.instances = deck_titles
            .iter()
            .enumerate()
            .map(|(index, title)| instance(&format!("{id}-{index}"), DECK_MODULE_ID, title))
            .collect();
        layout
    }

    fn titles(instances: &[ModuleInstance]) -> Vec<String> {
        instances
            .iter()
            .map(|instance| instance.title.clone())
            .collect()
    }

    /// The titles after a save of a layout with Deck windows that have these titles.
    fn titles_once_saved(deck_titles: &[&str]) -> Vec<String> {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts
            .save(deck_layout("main", true, deck_titles))
            .unwrap();
        let loaded = layouts.load("main").unwrap().unwrap();
        assert_eq!(fixture.stored_titles("main"), titles(&loaded.instances));
        titles(&loaded.instances)
    }

    const PLACE: WindowPlace = WindowPlace {
        x: 16.0,
        y: 240.0,
        width: 480.0,
        height: 208.0,
    };

    fn move_to(x: f64) -> InstancePatch {
        InstancePatch {
            x: Some(x),
            ..InstancePatch::default()
        }
    }

    /// Lets the debounce timer the test just started register itself, then moves the clock.
    fn advance(fixture: &Fixture, by: Duration) {
        fixture.runtime.block_on(async {
            tokio::task::yield_now().await;
            tokio::time::advance(by).await;
            tokio::task::yield_now().await;
        });
    }

    fn wait_until(condition: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_forgotten_module_has_no_settings_left_in_a_layout_that_is_switched_to() {
        let fixture = running();
        let layouts = fixture.open(Duration::ZERO);
        let mut first = layout("first", true);
        first.instances.push(ModuleInstance {
            settings_json: r#"{"text":"Mine"}"#.to_owned(),
            ..instance("jingles-1", "com.alice.jingles", "")
        });
        layouts.save(first).unwrap();
        layouts.save(layout("second", true)).unwrap();

        layouts.forget_settings("com.alice.jingles");
        layouts.switch_to("first").unwrap();

        let active = layouts.active().unwrap();
        let jingles = active.instances.iter().find(|it| it.id == "jingles-1");
        assert_eq!(jingles.unwrap().settings_json, "{}");
        let stored = fixture.stored_instance("first", "jingles-1").unwrap();
        assert_eq!(stored.settings_json, "{}");
    }

    #[test]
    fn the_settings_of_a_module_that_is_forgotten_do_not_come_back_with_the_next_change() {
        let fixture = running();
        let layouts = fixture.open(Duration::ZERO);
        let mut two = layout("main", true);
        two.instances[0].settings_json = r#"{"deck":1}"#.to_owned();
        two.instances.push(ModuleInstance {
            settings_json: r#"{"text":"Mine"}"#.to_owned(),
            ..instance("jingles-1", "com.alice.jingles", "")
        });
        layouts.save(two).unwrap();

        layouts.forget_settings("com.alice.jingles");
        layouts.flush();

        let settings = |id| fixture.stored_instance("main", id).unwrap().settings_json;
        assert_eq!(settings("jingles-1"), "{}");
        assert_eq!(settings("main-deck"), r#"{"deck":1}"#);
    }

    #[test]
    fn a_saved_layout_loads_with_its_instances() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        let saved = layout("main", false);

        layouts.save(saved.clone()).unwrap();

        let loaded = layouts.load("main").unwrap().unwrap();
        assert_eq!(loaded.instances, saved.instances);
        assert_eq!(
            (loaded.name.as_str(), loaded.is_active, loaded.created_at),
            ("Main", false, 1000)
        );
    }

    #[test]
    fn loading_an_unknown_layout_finds_nothing() {
        let fixture = running();

        assert_eq!(fixture.open(SAVE_DEBOUNCE).load("main").unwrap(), None);
    }

    #[test]
    fn the_host_stamps_the_save_time() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        let before = now_millis();

        layouts.save(layout("main", false)).unwrap();

        assert!(layouts.load("main").unwrap().unwrap().updated_at >= before);
    }

    #[test]
    fn list_returns_the_layouts_without_instances_in_the_order_they_were_saved() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.save(layout("b", false)).unwrap();
        layouts.save(layout("a", true)).unwrap();

        let listed = layouts.list().unwrap();

        let ids: Vec<_> = listed.iter().map(|summary| summary.id.as_str()).collect();
        assert_eq!(ids, ["b", "a"]);
        assert_eq!(
            listed
                .iter()
                .map(|summary| summary.is_active)
                .collect::<Vec<_>>(),
            [false, true]
        );
    }

    #[test]
    fn saving_again_replaces_the_instances() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.save(layout("main", false)).unwrap();

        let mut changed = layout("main", false);
        changed.instances = vec![instance("queue-1", "queue", "Main Queue")];
        layouts.save(changed.clone()).unwrap();

        assert_eq!(
            layouts.load("main").unwrap().unwrap().instances,
            changed.instances
        );
    }

    #[test]
    fn saving_an_active_layout_makes_it_the_only_active_one() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.save(layout("first", true)).unwrap();

        layouts.save(layout("second", true)).unwrap();

        let active: Vec<_> = layouts
            .list()
            .unwrap()
            .into_iter()
            .filter(|summary| summary.is_active)
            .map(|summary| summary.id)
            .collect();
        assert_eq!(active, ["second"]);
        assert_eq!(layouts.active().unwrap().id, "second");
    }

    #[test]
    fn a_switch_opens_the_other_layout_as_it_was_and_keeps_the_changes_of_the_first() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.save(layout("other", false)).unwrap();
        layouts.save(layout("main", true)).unwrap();
        let other = layouts.load("other").unwrap().unwrap();
        layouts.update_instance("main-deck", move_to(99.0));

        layouts.switch_to("other").unwrap();

        let active = layouts.active().unwrap();
        assert_eq!((active.id.as_str(), active.is_active), ("other", true));
        assert_eq!(active.instances, other.instances);
        assert_eq!(active.routing, other.routing);
        let stored = fixture.stored_instance("main", "main-deck").unwrap();
        assert_eq!(stored.x, 99.0);
        let open: Vec<bool> = layouts
            .list()
            .unwrap()
            .iter()
            .map(|it| it.is_active)
            .collect();
        assert_eq!(open, [true, false]);
        drop(layouts);
        assert_eq!(fixture.open(SAVE_DEBOUNCE).active().unwrap().id, "other");
    }

    /// The windows of a layout are on screen for a while after another one took over.
    #[test]
    fn a_change_to_a_window_lands_in_its_own_layout_when_another_one_is_open() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts
            .save(deck_layout("main", true, &["A", "B", "C", "FX"]))
            .unwrap();
        layouts.save(layout("other", true)).unwrap();
        let other = layouts.active().unwrap();

        layouts.update_instance("main-0", move_to(99.0));
        layouts.keep_setting("main-0", "volume", 0.5.into());
        layouts.remove_instance("main-1");
        let renamed = layouts.rename_instance("main-2", " Jingles ");
        let lettered = layouts.rename_instance("main-3", "");

        assert_eq!(renamed.as_deref(), Some("Jingles"));
        assert_eq!(
            lettered.as_deref(),
            Some("B"),
            "the first letter that is free"
        );
        assert_eq!(layouts.rename_instance("gone", "X"), None);
        assert_eq!(layouts.active().unwrap(), other);
        layouts.flush();
        drop(layouts);
        let layouts = fixture.open(SAVE_DEBOUNCE);
        assert_eq!(layouts.active().unwrap(), other);
        layouts.switch_to("main").unwrap();
        let main = layouts.active().unwrap();
        assert_eq!(titles(&main.instances), ["A", "Jingles", "B"]);
        assert_eq!(main.instances[0].x, 99.0);
        assert_eq!(main.instances[0].settings_json, r#"{"volume":0.5}"#);
        let decks = ["main-0", "main-2", "main-3"];
        let connected =
            decks.map(|deck| ["master", "monitor"].map(|bus| format!("{deck} → host:{bus}")));
        assert_eq!(connections(&main), connected.concat());
    }

    #[test]
    fn a_switch_back_has_the_changes_that_the_writer_has_yet_to_save() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.save(layout("main", true)).unwrap();
        layouts.save(layout("other", true)).unwrap();
        let release = fixture.stall_writer();

        layouts.update_instance("main-deck", move_to(99.0));
        let switching = {
            let layouts = layouts.clone();
            thread::spawn(move || layouts.switch_to("main"))
        };
        thread::sleep(Duration::from_millis(50));
        assert!(!switching.is_finished());
        release.send(()).unwrap();

        switching.join().unwrap().unwrap();
        let main = layouts.active().unwrap();
        assert_eq!((main.id.as_str(), main.instances[0].x), ("main", 99.0));
    }

    /// Starts to switch while the writer is held, and returns once the layout is the open one in memory.
    fn start_switch(
        layouts: &Layouts,
        id: &'static str,
    ) -> thread::JoinHandle<Result<(), LayoutError>> {
        let switching = {
            let layouts = layouts.clone();
            thread::spawn(move || layouts.switch_to(id))
        };
        wait_until(|| layouts.active().is_some_and(|active| active.id == id));
        switching
    }

    fn open_in_database(layouts: &Layouts) -> Vec<String> {
        let summaries = layouts.list().unwrap().into_iter();
        let open = summaries.filter(|summary| summary.is_active);
        open.map(|summary| summary.id).collect()
    }

    #[test]
    fn a_switch_that_the_database_refuses_keeps_the_changes_that_came_meanwhile() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.save(layout("other", false)).unwrap();
        layouts.save(layout("main", true)).unwrap();
        fixture.run_sql(REFUSE_INSTANCES);
        let release = fixture.stall_writer();
        let switching = start_switch(&layouts, "other");

        layouts.update_instance("main-deck", move_to(99.0));
        release.send(()).unwrap();

        assert!(switching.join().unwrap().is_err());
        let main = layouts.active().unwrap();
        assert_eq!((main.id.as_str(), main.instances[0].x), ("main", 99.0));
        fixture.run_sql("DROP TRIGGER refuse");
        let renamed = layouts.rename_instance("main-deck", "Later");
        assert_eq!(renamed.as_deref(), Some("Later"));
        layouts.flush();
        let stored = fixture.stored_instance("main", "main-deck").unwrap();
        assert_eq!((stored.x, stored.title.as_str()), (99.0, "Later"));
        assert_eq!(open_in_database(&layouts), ["main"]);
    }

    #[test]
    fn a_refused_switch_saves_the_change_that_was_waiting_when_it_began() {
        let fixture = paused();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.save(layout("other", false)).unwrap();
        layouts.save(layout("main", true)).unwrap();
        layouts.update_instance("main-deck", move_to(99.0));
        fixture.run_sql(REFUSE_INSTANCES);
        assert!(layouts.switch_to("other").is_err());
        fixture.run_sql("DROP TRIGGER refuse");

        advance(&fixture, SAVE_DEBOUNCE);

        wait_until(|| fixture.stored_instance("main", "main-deck").unwrap().x == 99.0);
    }

    /// The flush at shutdown can write the new layout as the open one before the switch fails.
    #[test]
    fn the_layout_that_comes_back_is_the_open_one_in_the_database_too() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.save(layout("other", false)).unwrap();
        layouts.save(layout("main", true)).unwrap();
        fixture.run_sql(REFUSE_INSTANCES);
        let release_first = fixture.stall_writer();
        let switching = start_switch(&layouts, "other");
        let (holds_switch, release_switch) = fixture.queue_stall("DROP TRIGGER refuse");
        release_first.send(()).unwrap();
        holds_switch.recv().unwrap();
        let (_, release_flush) = fixture.queue_stall("");
        let generation = lock(&layouts.inner.state).timer_generation;
        let flushing = {
            let layouts = layouts.clone();
            thread::spawn(move || layouts.flush())
        };
        wait_until(|| lock(&layouts.inner.state).timer_generation != generation);

        release_switch.send(()).unwrap();
        assert!(switching.join().unwrap().is_err());
        release_flush.send(()).unwrap();
        flushing.join().unwrap();
        assert_eq!(open_in_database(&layouts), ["other"]);
        layouts.flush();

        assert_eq!(layouts.active().unwrap().id, "main");
        assert_eq!(open_in_database(&layouts), ["main"]);
    }

    #[test]
    fn a_change_to_a_closed_layout_that_finds_the_writer_full_is_there_after_a_switch_back() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.save(layout("main", true)).unwrap();
        layouts.save(layout("other", true)).unwrap();
        let release = fixture.stall_writer();
        while fixture.db_writer.write(|_| Ok(())).is_ok() {}

        layouts.update_instance("main-deck", move_to(99.0));
        release.send(()).unwrap();
        wait_until(|| fixture.db_writer.write(|_| Ok(())).is_ok());
        layouts.switch_to("main").unwrap();

        assert_eq!(layouts.active().unwrap().instances[0].x, 99.0);
        let stored = fixture.stored_instance("main", "main-deck").unwrap();
        assert_eq!(stored.x, 99.0);
    }

    #[test]
    fn a_change_to_a_closed_layout_whose_save_failed_is_written_again() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.save(layout("main", true)).unwrap();
        layouts.save(layout("other", true)).unwrap();
        fixture.run_sql(REFUSE_INSTANCES);
        layouts.update_instance("main-deck", move_to(99.0));
        layouts.flush();
        fixture.run_sql("DROP TRIGGER refuse");

        layouts.flush();

        let stored = fixture.stored_instance("main", "main-deck").unwrap();
        assert_eq!(stored.x, 99.0);
        assert_eq!(open_in_database(&layouts), ["other"]);
    }

    #[test]
    fn a_switch_there_and_back_keeps_the_changes_to_both_layouts() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.save(layout("other", false)).unwrap();
        layouts.save(layout("main", true)).unwrap();
        let z_index = |z_index| InstancePatch {
            z_index: Some(z_index),
            ..InstancePatch::default()
        };

        layouts.update_instance("main-deck", move_to(99.0));
        layouts.switch_to("other").unwrap();
        layouts.update_instance("main-deck", z_index(5));
        layouts.update_instance("other-deck", move_to(55.0));
        layouts.switch_to("main").unwrap();
        layouts.update_instance("other-deck", z_index(6));
        layouts.update_instance("main-deck", InstancePatch::default());

        let both = [("main", "main-deck"), ("other", "other-deck")];
        let changed = [(99.0, 5), (55.0, 6)];
        let in_memory = both.map(|(id, _)| layouts.load(id).unwrap().unwrap().instances[0].clone());
        assert_eq!(in_memory.map(|deck| (deck.x, deck.z_index)), changed);
        layouts.flush();
        let stored = both.map(|(id, deck)| fixture.stored_instance(id, deck).unwrap());
        assert_eq!(stored.map(|deck| (deck.x, deck.z_index)), changed);
        assert_eq!(open_in_database(&layouts), ["main"]);
    }

    #[test]
    fn a_switch_to_the_open_layout_or_to_none_changes_nothing() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.save(layout("main", true)).unwrap();
        layouts.update_instance("main-deck", move_to(99.0));
        let before = layouts.active().unwrap();

        layouts.switch_to("main").unwrap();
        let unknown = layouts.switch_to("gone");

        assert_eq!(unknown, Err(LayoutError::NotFound("gone".to_owned())));
        assert_eq!(layouts.active().unwrap(), before);
    }

    #[test]
    fn saving_the_active_layout_as_inactive_leaves_no_active_layout() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.save(layout("main", true)).unwrap();

        layouts.save(layout("main", false)).unwrap();

        assert_eq!(layouts.active(), None);
    }

    #[test]
    fn saving_another_layout_keeps_the_active_one() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.save(layout("main", true)).unwrap();

        layouts.save(layout("other", false)).unwrap();

        assert_eq!(layouts.active().unwrap().id, "main");
    }

    #[test]
    fn a_save_that_reuses_an_instance_id_of_another_layout_is_refused() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.save(layout("main", true)).unwrap();
        let mut copy = layout("copy", true);
        copy.instances = layout("main", true).instances;

        let refused = layouts.save(copy);

        assert_eq!(
            refused,
            Err(LayoutError::InstanceIdTaken("main-deck".to_string()))
        );
        assert_eq!(layouts.load("copy").unwrap(), None);
        assert_eq!(layouts.active().unwrap().id, "main");
        assert_eq!(
            layouts.load("main").unwrap().unwrap().instances,
            layout("main", true).instances
        );
    }

    #[test]
    fn a_save_that_repeats_an_instance_id_is_refused() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        let mut repeated = layout("main", true);
        repeated
            .instances
            .push(instance("main-deck", "queue", "Queue"));

        let refused = layouts.save(repeated);

        assert_eq!(
            refused,
            Err(LayoutError::InstanceIdTaken("main-deck".to_string()))
        );
        assert_eq!(layouts.active(), None);
        assert_eq!(layouts.list().unwrap(), []);
    }

    #[test]
    fn a_save_may_keep_the_instance_ids_the_layout_already_owns() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.save(layout("main", true)).unwrap();

        assert_eq!(layouts.save(layout("main", true)), Ok(()));
    }

    #[test]
    fn a_write_the_database_refuses_leaves_the_active_layout_alone() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.save(layout("main", true)).unwrap();
        let release = fixture.stall_writer();
        let rival = fixture
            .db_writer
            .write(|conn| {
                let row = streamline_db::layouts::Layout {
                    id: "rival".to_string(),
                    name: "Rival".to_string(),
                    is_active: false,
                    created_at: 1,
                    updated_at: 1,
                };
                layouts::save(conn, &row)?;
                module_instances::replace(
                    conn,
                    "rival",
                    &[instance("new-deck", DECK_MODULE_ID, "B")],
                )
            })
            .unwrap();
        let saving = {
            let layouts = layouts.clone();
            std::thread::spawn(move || {
                let mut other = layout("other", true);
                other.instances = vec![instance("new-deck", DECK_MODULE_ID, "C")];
                layouts.save(other)
            })
        };
        std::thread::sleep(Duration::from_millis(100));

        release.send(()).unwrap();

        assert!(saving.join().unwrap().is_err());
        rival.blocking_recv().unwrap().unwrap();
        assert_eq!(layouts.active().unwrap().id, "main");
        assert_eq!(layouts.load("other").unwrap(), None);
    }

    #[test]
    fn saving_again_keeps_the_stored_created_at() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.save(layout("main", true)).unwrap();

        let mut again = layout("main", true);
        again.created_at = 5;
        layouts.save(again).unwrap();

        assert_eq!(layouts.load("main").unwrap().unwrap().created_at, 1000);
        assert_eq!(layouts.list().unwrap()[0].created_at, 1000);
    }

    #[test]
    fn the_active_layout_is_restored_after_a_restart() {
        let fixture = running();
        let first_run = fixture.open(SAVE_DEBOUNCE);
        assert_eq!(first_run.active(), None);
        first_run.save(layout("other", false)).unwrap();
        first_run.save(layout("main", true)).unwrap();
        drop(first_run);

        let restarted = fixture.open(SAVE_DEBOUNCE);

        let restored = restarted.active().unwrap();
        assert_eq!(restored.id, "main");
        assert_eq!(restored.instances, layout("main", true).instances);
    }

    #[test]
    fn export_of_an_unknown_layout_is_not_found() {
        let fixture = running();

        let refused = fixture.open(SAVE_DEBOUNCE).export("L1");

        assert_eq!(refused, Err(LayoutError::NotFound("L1".to_string())));
        assert_eq!(refused.unwrap_err().to_string(), "layout L1 not found");
    }

    #[test]
    fn export_has_the_layout_and_its_instances() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.save(layout("main", false)).unwrap();

        let exported: Value = serde_json::from_str(&layouts.export("main").unwrap()).unwrap();

        assert_eq!(exported["id"], "main");
        assert_eq!(exported["isActive"], false);
        assert_eq!(exported["instances"].as_array().unwrap().len(), 1);
        assert_eq!(exported["instances"][0]["moduleId"], "streamline.deck");
        assert_eq!(exported["instances"][0]["zIndex"], 1);
        assert_eq!(exported["instances"][0]["settingsJson"], "{}");
    }

    #[test]
    fn import_gives_the_layout_and_every_instance_a_new_id() {
        let mut original = layout("L1", true);
        original
            .instances
            .push(instance("inst-2", "queue", "Main Queue"));
        let json = serde_json::to_string(&original).unwrap();
        let before = now_millis();

        let imported = Layout::import(&json).unwrap();

        assert_ne!(imported.id, original.id);
        assert!(!imported.is_active);
        assert!(imported.created_at >= before && imported.updated_at >= before);
        assert_eq!(imported.name, original.name);
        assert_eq!(imported.instances.len(), 2);
        for (copy, source) in imported.instances.iter().zip(&original.instances) {
            assert_ne!(copy.id, source.id);
            assert_eq!(
                ModuleInstance {
                    id: source.id.clone(),
                    ..copy.clone()
                },
                *source
            );
        }
        assert_ne!(imported.instances[0].id, imported.instances[1].id);
        assert_ne!(Layout::import(&json).unwrap().id, imported.id);
    }

    /// An export of the app before the Deck and the Library got an id in `streamline.*`: two
    /// decks, the Library, the Local Output, the Encoders and a window of a module the app does
    /// not know.
    const EXPORT_BEFORE_MODULE_IDS: &str = r#"{
        "id": "main", "name": "Main", "isActive": true, "createdAt": 1, "updatedAt": 2,
        "instances": [
            {"id": "deck-a", "moduleId": "deck", "title": "A", "x": 20.0, "y": 20.0,
             "width": 420.0, "height": 260.0, "zIndex": 1, "minimized": false,
             "settingsJson": "{\"tips\":false}"},
            {"id": "deck-b", "moduleId": "deck", "title": "Jingles", "x": 460.0, "y": 20.0,
             "width": 420.0, "height": 260.0, "zIndex": 2, "minimized": false,
             "settingsJson": "{}"},
            {"id": "library-a", "moduleId": "library", "title": "", "x": 20.0, "y": 300.0,
             "width": 520.0, "height": 420.0, "zIndex": 3, "minimized": true,
             "settingsJson": "{\"compact\":true}"},
            {"id": "output-a", "moduleId": "streamline.local-output", "title": "", "x": 560.0,
             "y": 300.0, "width": 420.0, "height": 200.0, "zIndex": 4, "minimized": false,
             "settingsJson": "{}"},
            {"id": "encoders-a", "moduleId": "streamline.encoders", "title": "", "x": 560.0,
             "y": 520.0, "width": 520.0, "height": 420.0, "zIndex": 5, "minimized": false,
             "settingsJson": "{}"},
            {"id": "plugin-a", "moduleId": "acme.thing", "title": "Plugin", "x": 900.0,
             "y": 20.0, "width": 300.0, "height": 200.0, "zIndex": 6, "minimized": false,
             "settingsJson": "{\"keep\":\"me\"}"}
        ]
    }"#;

    fn modules_and_titles(layout: &Layout) -> Vec<(&str, &str)> {
        layout
            .instances
            .iter()
            .map(|instance| (instance.module_id.as_str(), instance.title.as_str()))
            .collect()
    }

    #[test]
    fn import_gives_an_export_from_before_the_new_module_ids_the_new_ids() {
        let imported = Layout::import(EXPORT_BEFORE_MODULE_IDS).unwrap();

        assert_eq!(
            modules_and_titles(&imported),
            [
                ("streamline.deck", "A"),
                ("streamline.deck", "Jingles"),
                ("streamline.library", ""),
                ("streamline.local-output", ""),
                ("streamline.encoders", ""),
                ("acme.thing", "Plugin"),
            ]
        );
        let library = &imported.instances[2];
        assert_eq!(
            (
                library.x,
                library.y,
                library.width,
                library.height,
                library.z_index
            ),
            (20.0, 300.0, 520.0, 420.0, 3)
        );
        assert!(library.minimized);
        assert_eq!(library.settings_json, r#"{"compact":true}"#);
    }

    #[test]
    fn import_changes_no_module_id_of_an_export_that_has_the_new_ones() {
        let exported = EXPORT_BEFORE_MODULE_IDS
            .replace(r#""deck""#, r#""streamline.deck""#)
            .replace(r#""library""#, r#""streamline.library""#);

        let imported = Layout::import(&exported).unwrap();

        assert_eq!(
            modules_and_titles(&imported),
            modules_and_titles(&Layout::import(EXPORT_BEFORE_MODULE_IDS).unwrap())
        );
    }

    #[test]
    fn import_keeps_the_id_of_a_module_that_only_looks_like_the_deck_or_the_library() {
        let imported = import_instances(
            ["acme.deck", "deck-plus", "Deck", "library.old", "queue", ""]
                .map(|module_id| instance("window", module_id, ""))
                .to_vec(),
        );

        let module_ids: Vec<_> = imported
            .iter()
            .map(|instance| instance.module_id.as_str())
            .collect();
        assert_eq!(
            module_ids,
            ["acme.deck", "deck-plus", "Deck", "library.old", "queue", ""]
        );
    }

    #[test]
    fn import_changes_only_the_module_id_of_a_layout_that_says_deck_and_library_elsewhere() {
        let mut original = layout("deck", true);
        original.name = "deck".to_string();
        original.instances = vec![
            with_settings(
                instance("deck", "deck", "deck"),
                r#"{"folderId":"library","linkedDeckIds":["deck"]}"#,
            ),
            instance("library-a", "library", "library"),
        ];

        let imported = Layout::import(&serde_json::to_string(&original).unwrap()).unwrap();

        assert_eq!(imported.name, "deck");
        assert_eq!(
            modules_and_titles(&imported),
            [
                ("streamline.deck", "deck"),
                ("streamline.library", "library")
            ]
        );
        assert_eq!(
            settings_of(&imported.instances[0]),
            json!({ "folderId": "library", "linkedDeckIds": [imported.instances[0].id] })
        );
    }

    /// The version of the schema before the migration that renames the Deck and the Library.
    const SCHEMA_BEFORE_MODULE_IDS: i32 = 5;

    /// What the app before the new module ids left in the database: Deck and Library windows
    /// with the old ids, in more than one layout.
    const PROFILE_BEFORE_MODULE_IDS: &str = "
        INSERT INTO layouts (id, name, is_active, created_at, updated_at)
            VALUES ('main', 'Main', 1, 1, 1), ('deck', 'deck', 0, 1, 1);
        INSERT INTO module_instances (id, layout_id, module_id, title, x, y, width, height, z_index, settings_json)
            VALUES ('deck-a', 'main', 'deck', '', 20, 20, 420, 260, 1, '{\"tips\":false}'),
                   ('library-a', 'main', 'library', '', 20, 300, 520, 420, 2, '{\"compact\":true}'),
                   ('encoders-a', 'main', 'streamline.encoders', '', 560, 300, 520, 420, 3, '{}'),
                   ('plugin-a', 'main', 'acme.thing', 'Plugin', 900, 20, 300, 200, 4, '{}'),
                   ('deck', 'deck', 'deck', 'deck', 10, 10, 400, 300, 1, '{}');
    ";

    #[test]
    fn a_layout_saved_before_the_new_module_ids_opens_with_them_and_keeps_its_places() {
        let fixture = Fixture::with_database(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap(),
            |path| {
                let database =
                    streamline_db::open_at_version(path, SCHEMA_BEFORE_MODULE_IDS).unwrap();
                database.execute_batch(PROFILE_BEFORE_MODULE_IDS).unwrap();
                database
            },
        );

        let layouts = fixture.open(SAVE_DEBOUNCE);

        let active = layouts.active().unwrap();
        assert_eq!(
            modules_and_titles(&active),
            [
                ("streamline.deck", "A"),
                ("streamline.library", ""),
                ("streamline.encoders", ""),
                ("acme.thing", "Plugin"),
            ]
        );
        let library = &active.instances[1];
        assert_eq!(
            (
                library.id.as_str(),
                library.x,
                library.y,
                library.width,
                library.height
            ),
            ("library-a", 20.0, 300.0, 520.0, 420.0)
        );
        assert_eq!(library.settings_json, r#"{"compact":true}"#);
        let other = fixture.stored("deck").unwrap().0;
        assert_eq!(other[0].module_id, "streamline.deck");
        assert_eq!(layouts.list().unwrap().len(), 2);
        assert!(
            layouts
                .list()
                .unwrap()
                .iter()
                .any(|layout| layout.name == "deck")
        );
    }

    fn with_settings(mut instance: ModuleInstance, settings: &str) -> ModuleInstance {
        instance.settings_json = settings.to_string();
        instance
    }

    fn settings_of(instance: &ModuleInstance) -> Value {
        serde_json::from_str(&instance.settings_json).unwrap()
    }

    fn import_instances(instances: Vec<ModuleInstance>) -> Vec<ModuleInstance> {
        let mut original = layout("L1", true);
        original.instances = instances;
        Layout::import(&serde_json::to_string(&original).unwrap())
            .unwrap()
            .instances
    }

    #[test]
    fn import_points_a_queue_at_the_copied_decks_and_leaves_the_original_alone() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        let mut original = layout("main", true);
        original.instances = vec![
            instance("deck-a", DECK_MODULE_ID, "A"),
            instance("deck-b", DECK_MODULE_ID, "B"),
            with_settings(
                instance("queue", "queue", "Queue"),
                r#"{"linkedDeckIds":["deck-a","deck-b"]}"#,
            ),
        ];
        layouts.save(original.clone()).unwrap();

        let copy = Layout::import(&layouts.export("main").unwrap()).unwrap();
        layouts.save(copy.clone()).unwrap();

        let [deck_a, deck_b, queue] = &copy.instances[..] else {
            panic!("the copy has three windows");
        };
        assert_eq!(
            settings_of(queue),
            json!({ "linkedDeckIds": [deck_a.id, deck_b.id] })
        );
        assert_eq!(
            layouts.load("main").unwrap().unwrap().instances,
            original.instances
        );
    }

    #[test]
    fn import_replaces_an_instance_id_wherever_it_sits_in_the_settings() {
        let imported = import_instances(vec![
            instance("deck-a", DECK_MODULE_ID, "A"),
            instance("deck-b", DECK_MODULE_ID, "B"),
            with_settings(
                instance("mixer", "mixer", "Mixer"),
                r#"{"main":"deck-a","groups":[{"members":["deck-b",["deck-a"]]}],"label":"deck-a 2","volume":0.5,"muted":false,"next":null}"#,
            ),
        ]);

        assert_eq!(
            settings_of(&imported[2]),
            json!({
                "main": imported[0].id,
                "groups": [{ "members": [imported[1].id, [imported[0].id]] }],
                "label": "deck-a 2",
                "volume": 0.5,
                "muted": false,
                "next": null,
            })
        );
    }

    #[test]
    fn import_leaves_a_reference_to_an_id_outside_the_layout_as_it_is() {
        let imported = import_instances(vec![
            instance("deck-a", DECK_MODULE_ID, "A"),
            with_settings(
                instance("queue", "queue", "Queue"),
                r#"{"linkedDeckIds":["deleted-deck","deck-a"]}"#,
            ),
        ]);

        assert_eq!(
            settings_of(&imported[1]),
            json!({ "linkedDeckIds": ["deleted-deck", imported[0].id] })
        );
    }

    #[test]
    fn import_leaves_settings_that_are_not_json_as_they_are_and_remaps_the_rest() {
        let imported = import_instances(vec![
            instance("deck-a", DECK_MODULE_ID, "A"),
            with_settings(
                instance("queue", "queue", "Queue"),
                r#"{"linkedDeckIds": ["deck-a""#,
            ),
            with_settings(
                instance("other-queue", "queue", "Other"),
                r#"{"linkedDeckIds":["deck-a"]}"#,
            ),
        ]);

        assert_eq!(imported[1].settings_json, r#"{"linkedDeckIds": ["deck-a""#);
        assert_eq!(
            settings_of(&imported[2]),
            json!({ "linkedDeckIds": [imported[0].id] })
        );
    }

    #[test]
    fn import_keeps_settings_without_a_reference_exactly_as_written() {
        let settings = "{ \"volume\": 0.50,\n  \"label\": \"deck-z\" }";

        let imported = import_instances(vec![
            instance("deck-a", DECK_MODULE_ID, "A"),
            with_settings(instance("mixer", "mixer", "Mixer"), settings),
        ]);

        assert_eq!(imported[1].settings_json, settings);
    }

    #[test]
    fn import_rejects_what_is_not_a_layout() {
        for json in ["not json", r#"{"id": "L1"}"#, "[]"] {
            let refused = Layout::import(json);

            assert!(
                matches!(refused, Err(LayoutError::InvalidJson(_))),
                "{json}: {refused:?}"
            );
        }
    }

    #[test]
    fn an_exported_layout_imports_as_a_copy_that_saves_next_to_the_original() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.save(layout("main", true)).unwrap();

        let copy = Layout::import(&layouts.export("main").unwrap()).unwrap();
        layouts.save(copy.clone()).unwrap();

        assert_eq!(layouts.list().unwrap().len(), 2);
        assert_eq!(layouts.active().unwrap().id, "main");
        assert_eq!(
            layouts.load(&copy.id).unwrap().unwrap().instances,
            copy.instances
        );
    }

    #[test]
    fn update_instance_changes_only_the_given_fields_of_the_matching_instance() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        let mut saved = layout("main", true);
        saved.instances.push(instance("other", "queue", "Queue"));
        layouts.save(saved).unwrap();

        layouts.update_instance(
            "main-deck",
            InstancePatch {
                x: Some(99.0),
                minimized: Some(true),
                ..InstancePatch::default()
            },
        );

        let active = layouts.active().unwrap();
        assert_eq!(
            active.instances[0],
            ModuleInstance {
                x: 99.0,
                minimized: true,
                ..instance("main-deck", DECK_MODULE_ID, "A")
            }
        );
        assert_eq!(active.instances[1], instance("other", "queue", "Queue"));
    }

    #[test]
    fn a_kept_setting_leaves_the_other_ones_alone_and_is_saved() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        for (settings_json, expected) in [
            (
                r#"{"volume":1,"other":"kept"}"#,
                json!({"volume": 0.5, "other": "kept"}),
            ),
            ("not settings", json!({"volume": 0.5})),
        ] {
            let mut saved = layout("main", true);
            saved.instances[0].settings_json = settings_json.to_owned();
            layouts.save(saved).unwrap();

            layouts.keep_setting("main-deck", "volume", json!(0.5));
            layouts.keep_setting("inst-99", "volume", json!(0.5));
            layouts.flush();

            let (instances, _) = fixture.stored("main").unwrap();
            let settings: Value = serde_json::from_str(&instances[0].settings_json).unwrap();
            assert_eq!(settings, expected);
        }
    }

    #[test]
    fn update_instance_does_nothing_for_an_unknown_instance_or_without_an_active_layout() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.update_instance("main-deck", move_to(99.0));
        assert_eq!(layouts.active(), None);
        layouts.save(layout("main", true)).unwrap();

        layouts.update_instance("inst-99", move_to(99.0));

        assert_eq!(
            layouts.active().unwrap().instances,
            layout("main", true).instances
        );
    }

    #[test]
    fn a_window_gets_the_name_without_the_spaces_around_it_and_it_is_saved() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_millis(1));
        layouts
            .save(deck_layout("main", true, &["A", "B"]))
            .unwrap();
        let other = fixture.stored_instance("main", "main-1").unwrap();

        let renamed = layouts.rename_instance("main-0", "  Studio 1 ");

        assert_eq!(renamed.as_deref(), Some("Studio 1"));
        wait_until(|| {
            let (stored, _) = fixture.stored("main").unwrap();
            titles(&stored) == ["Studio 1", "B"] && stored[1] == other
        });
    }

    #[test]
    fn two_windows_may_have_the_same_name() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts
            .save(deck_layout("main", true, &["A", "B"]))
            .unwrap();

        assert_eq!(layouts.rename_instance("main-1", "A").as_deref(), Some("A"));
    }

    #[test]
    fn an_empty_name_takes_the_title_off_and_gives_a_deck_a_letter_again() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        let mut saved = deck_layout("main", true, &["Studio", "A"]);
        saved
            .instances
            .push(instance("library", LIBRARY_MODULE_ID, "Jingles"));
        layouts.save(saved).unwrap();

        assert_eq!(layouts.rename_instance("main-0", " ").as_deref(), Some("B"));
        assert_eq!(layouts.rename_instance("library", "").as_deref(), Some(""));
        assert_eq!(layouts.rename_instance("gone", "A"), None);
        assert_eq!(titles(&layouts.active().unwrap().instances), ["B", "A", ""]);
    }

    #[test]
    fn a_name_of_which_nothing_shows_is_an_empty_one() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts
            .save(deck_layout("main", true, &["Studio", "A"]))
            .unwrap();

        for name in [
            "\u{200b}",
            "\u{2060}",
            " \u{200b} \u{202e}\u{202c} ",
            "\u{200d}",
        ] {
            let renamed = layouts.rename_instance("main-0", name);
            assert_eq!(renamed.as_deref(), Some("B"), "{name:?}");
        }
    }

    #[test]
    fn a_name_keeps_what_shows_and_loses_what_hides_or_turns_the_text() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.save(deck_layout("main", true, &["A"])).unwrap();

        for (name, kept) in [
            ("\u{202e}oidutS\u{202c}", "oidutS"),
            ("\u{2066}Studio\u{2069} 1", "Studio 1"),
            ("Stu\u{200b}dio\u{7}\n", "Studio"),
            ("\u{2060} Studio \u{2060}", "Studio"),
            (
                "👩\u{200d}👩\u{200d}👧 Family",
                "👩\u{200d}👩\u{200d}👧 Family",
            ),
            ("استوديو البث", "استوديو البث"),
            ("می\u{200c}خواهم", "می\u{200c}خواهم"),
            ("אולפן ג'ינגלים", "אולפן ג'ינגלים"),
        ] {
            let renamed = layouts.rename_instance("main-0", name);
            assert_eq!(renamed.as_deref(), Some(kept), "{name:?}");
        }
    }

    #[test]
    fn a_name_that_is_too_long_ends_after_the_last_whole_character_that_fits() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.save(deck_layout("main", true, &["A"])).unwrap();
        // Five characters to the computer, and one to the user.
        let family = "👩\u{200d}👩\u{200d}👧";

        for (name, kept) in [
            ("é".repeat(150), "é".repeat(100)),
            (
                format!("{}{family}", "a".repeat(95)),
                format!("{}{family}", "a".repeat(95)),
            ),
            (format!("{}{family}", "a".repeat(96)), "a".repeat(96)),
            (format!("{} b", "a".repeat(99)), "a".repeat(99)),
        ] {
            let renamed = layouts.rename_instance("main-0", &name);
            assert_eq!(renamed, Some(kept), "{name:?}");
        }
    }

    #[test]
    fn a_microphone_that_gets_another_local_output_for_its_dj_goes_there_at_once() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        let mut main = layout("main", true);
        main.instances = vec![
            instance("booth", LOCAL_OUTPUT_MODULE_ID, ""),
            instance("phones", LOCAL_OUTPUT_MODULE_ID, ""),
            instance("mic", MICROPHONE_MODULE_ID, ""),
        ];
        layouts.save(main).unwrap();
        let settings = |settings: &str| InstancePatch {
            settings_json: Some(settings.to_owned()),
            ..InstancePatch::default()
        };
        let heard_in = || {
            let edges = layouts.active().unwrap().routing.edges;
            let mut edges = edges.into_iter();
            let edge = edges.find(|edge| edge.from.port == routing::SELF_MONITOR);
            edge.map(|edge| edge.to.node.to_string()).unwrap()
        };
        assert_eq!(heard_in(), "booth");

        assert!(!layouts.update_instance("mic", move_to(99.0)));
        assert!(!layouts.update_instance("mic", settings(r#"{"gainDb":3}"#)));
        assert_eq!(heard_in(), "booth");
        assert!(layouts.update_instance("mic", settings(r#"{"monitorOutput":"phones"}"#)));
        assert_eq!(heard_in(), "phones");
        assert!(layouts.update_instance("mic", settings("{}")));
        assert_eq!(heard_in(), "booth");
    }

    #[test]
    fn a_new_window_is_empty_and_in_front_of_the_others_and_a_deck_gets_the_first_free_letter() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        let mut saved = deck_layout("main", true, &["A", "C"]);
        saved.instances[0].z_index = 7;
        layouts.save(saved).unwrap();

        let deck = layouts.add_instance(DECK_MODULE_ID, PLACE, "Default");
        let library = layouts.add_instance(LIBRARY_MODULE_ID, PLACE, "Default");

        let empty = ModuleInstance {
            x: 16.0,
            y: 240.0,
            width: 480.0,
            height: 208.0,
            z_index: 8,
            ..instance(&deck.id, DECK_MODULE_ID, "B")
        };
        assert_eq!(deck, empty);
        assert_eq!((library.title.as_str(), library.z_index), ("", 9));
        let active = layouts.active().unwrap();
        assert_eq!(titles(&active.instances), ["A", "C", "B", ""]);
        assert_eq!(active.instances[2..], [deck, library]);
    }

    #[test]
    fn a_window_that_comes_or_goes_is_saved_and_the_others_stay_as_they_are() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_millis(1));
        layouts
            .save(deck_layout("main", true, &["A", "B"]))
            .unwrap();
        let stays = fixture.stored_instance("main", "main-1").unwrap();

        let added = layouts.add_instance(LIBRARY_MODULE_ID, PLACE, "Default");
        layouts.remove_instance("main-0");

        wait_until(|| fixture.stored("main").unwrap().0 == [stays.clone(), added.clone()]);
    }

    #[test]
    fn a_letter_is_free_again_once_its_deck_is_gone() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts
            .save(deck_layout("main", true, &["A", "B"]))
            .unwrap();

        layouts.remove_instance("main-0");

        let deck = layouts.add_instance(DECK_MODULE_ID, PLACE, "Default");
        assert_eq!(deck.title, "A");
    }

    #[test]
    fn a_window_without_an_active_layout_gets_one_that_is_there_after_a_restart() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));

        let deck = layouts.add_instance(DECK_MODULE_ID, PLACE, "Default");
        layouts.flush();

        let restarted = fixture.open(SAVE_DEBOUNCE).active().unwrap();
        assert_eq!(
            (restarted.name.as_str(), restarted.is_active),
            ("Default", true)
        );
        assert_eq!(restarted.instances, [deck]);
    }

    #[test]
    fn removing_an_unknown_window_changes_nothing() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.remove_instance("main-0");
        assert_eq!(layouts.active(), None);
        layouts.save(layout("main", true)).unwrap();
        let before = layouts.active();

        layouts.remove_instance("inst-99");

        assert_eq!(layouts.active(), before);
    }

    #[test]
    fn the_active_layout_loads_with_changes_the_database_does_not_have_yet() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.save(layout("main", true)).unwrap();

        layouts.update_instance("main-deck", move_to(99.0));

        assert_eq!(layouts.load("main").unwrap().unwrap().instances[0].x, 99.0);
        assert_eq!(
            fixture.stored_instance("main", "main-deck").unwrap().x,
            10.0
        );
        assert_eq!(
            serde_json::from_str::<Value>(&layouts.export("main").unwrap()).unwrap()["instances"]
                [0]["x"],
            99.0
        );
    }

    #[test]
    fn a_change_is_saved_once_the_debounce_has_passed() {
        let fixture = paused();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.save(layout("main", true)).unwrap();

        layouts.update_instance("main-deck", move_to(99.0));
        advance(&fixture, SAVE_DEBOUNCE - Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(
            fixture.stored_instance("main", "main-deck").unwrap().x,
            10.0
        );

        advance(&fixture, Duration::from_millis(2));
        wait_until(|| fixture.stored_instance("main", "main-deck").unwrap().x == 99.0);
    }

    #[test]
    fn every_change_restarts_the_wait_and_the_save_has_them_all() {
        let fixture = paused();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.save(layout("main", true)).unwrap();
        let almost = Duration::from_millis(400);

        layouts.update_instance("main-deck", move_to(99.0));
        advance(&fixture, almost);
        layouts.update_instance(
            "main-deck",
            InstancePatch {
                width: Some(640.0),
                ..InstancePatch::default()
            },
        );
        advance(&fixture, almost);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(
            fixture.stored_instance("main", "main-deck").unwrap().x,
            10.0
        );

        advance(&fixture, Duration::from_millis(101));
        wait_until(|| fixture.stored_instance("main", "main-deck").unwrap().width == 640.0);
        assert_eq!(
            fixture.stored_instance("main", "main-deck").unwrap().x,
            99.0
        );
    }

    #[test]
    fn flush_writes_a_change_that_is_still_waiting() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.save(layout("main", true)).unwrap();
        layouts.update_instance("main-deck", move_to(99.0));

        layouts.flush();

        assert_eq!(
            fixture.stored_instance("main", "main-deck").unwrap().x,
            99.0
        );
    }

    #[test]
    fn a_change_survives_a_restart_after_a_flush() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.save(layout("main", true)).unwrap();
        layouts.update_instance("main-deck", move_to(99.0));
        layouts.flush();
        drop(layouts);

        let restarted = fixture.open(SAVE_DEBOUNCE);

        assert_eq!(restarted.active().unwrap().instances[0].x, 99.0);
    }

    #[test]
    fn flush_without_a_waiting_change_writes_nothing() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.save(layout("main", true)).unwrap();
        fixture.run_sql("DELETE FROM layouts");

        layouts.flush();

        assert_eq!(fixture.stored("main"), None);
    }

    #[test]
    fn flush_after_a_save_that_went_through_writes_nothing() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_millis(20));
        layouts.save(layout("main", true)).unwrap();
        layouts.update_instance("main-deck", move_to(99.0));
        wait_until(|| !lock(&layouts.inner.state).is_dirty());
        fixture.run_sql("DELETE FROM layouts");

        layouts.flush();

        assert_eq!(fixture.stored("main"), None);
    }

    #[test]
    fn flush_writes_a_change_whose_save_failed() {
        let fixture = paused();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.save(layout("main", true)).unwrap();
        fixture.run_sql(
            "CREATE TRIGGER refuse BEFORE INSERT ON module_instances
             BEGIN SELECT RAISE(ABORT, 'refused'); END",
        );
        layouts.update_instance("main-deck", move_to(99.0));
        advance(&fixture, SAVE_DEBOUNCE);
        std::thread::sleep(Duration::from_millis(100));
        advance(&fixture, Duration::from_millis(1));
        fixture.run_sql("DROP TRIGGER refuse");
        assert_eq!(
            fixture.stored_instance("main", "main-deck").unwrap().x,
            10.0
        );

        layouts.flush();

        assert_eq!(
            fixture.stored_instance("main", "main-deck").unwrap().x,
            99.0
        );
    }

    const REFUSE_INSTANCES: &str = "CREATE TRIGGER refuse BEFORE INSERT ON module_instances
         BEGIN SELECT RAISE(ABORT, 'refused'); END";

    #[test]
    fn a_restored_layout_is_written_over_what_a_flush_wrote_for_the_failed_save() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.save(layout("main", true)).unwrap();
        fixture.run_sql(REFUSE_INSTANCES);
        let release_first = fixture.stall_writer();
        let saving = {
            let layouts = layouts.clone();
            std::thread::spawn(move || {
                let mut renamed = layout("main", true);
                renamed.instances[0].title = "Renamed".to_string();
                layouts.save(renamed)
            })
        };
        wait_until(|| {
            layouts
                .active()
                .is_some_and(|active| active.instances[0].title == "Renamed")
        });
        let (holds_save, release_save) = fixture.queue_stall("DROP TRIGGER refuse");
        release_first.send(()).unwrap();
        holds_save.recv().unwrap();
        let (_, release_flush) = fixture.queue_stall("");
        let generation = lock(&layouts.inner.state).timer_generation;
        let flushing = {
            let layouts = layouts.clone();
            std::thread::spawn(move || layouts.flush())
        };
        wait_until(|| lock(&layouts.inner.state).timer_generation != generation);

        release_save.send(()).unwrap();
        assert!(saving.join().unwrap().is_err());
        release_flush.send(()).unwrap();
        flushing.join().unwrap();
        assert_eq!(
            fixture.stored_instance("main", "main-deck").unwrap().title,
            "Renamed"
        );
        layouts.flush();

        assert_eq!(
            fixture.stored_instance("main", "main-deck").unwrap().title,
            "A"
        );
    }

    #[test]
    fn a_failed_save_leaves_a_saved_layout_saved() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.save(layout("main", true)).unwrap();
        fixture.run_sql(REFUSE_INSTANCES);
        assert!(layouts.save(layout("main", true)).is_err());
        fixture.run_sql("DROP TRIGGER refuse; DELETE FROM layouts");

        layouts.flush();

        assert_eq!(fixture.stored("main"), None);
    }

    #[test]
    fn a_failed_save_leaves_a_waiting_change_waiting() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.save(layout("main", true)).unwrap();
        layouts.update_instance("main-deck", move_to(99.0));
        fixture.run_sql(REFUSE_INSTANCES);
        assert!(layouts.save(layout("main", true)).is_err());
        fixture.run_sql("DROP TRIGGER refuse");

        layouts.flush();

        assert_eq!(
            fixture.stored_instance("main", "main-deck").unwrap().x,
            99.0
        );
    }

    #[test]
    fn switching_the_active_layout_saves_the_changes_the_old_one_was_waiting_on() {
        let fixture = paused();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.save(layout("a", true)).unwrap();
        layouts.update_instance("a-deck", move_to(99.0));
        advance(&fixture, Duration::from_millis(100));

        layouts.save(layout("b", true)).unwrap();

        assert_eq!(fixture.stored_instance("a", "a-deck").unwrap().x, 99.0);
        advance(&fixture, SAVE_DEBOUNCE);
        std::thread::sleep(Duration::from_millis(100));
        let active: Vec<_> = layouts
            .list()
            .unwrap()
            .into_iter()
            .filter(|summary| summary.is_active)
            .map(|summary| summary.id)
            .collect();
        assert_eq!(active, ["b"]);
        assert_eq!(layouts.active().unwrap().id, "b");
    }

    #[test]
    fn a_change_made_while_a_save_commits_lands_on_the_new_layout() {
        let fixture = paused();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.save(layout("a", true)).unwrap();
        let release = fixture.stall_writer();
        let saving = {
            let layouts = layouts.clone();
            std::thread::spawn(move || layouts.save(layout("b", true)))
        };
        wait_until(|| layouts.active().is_some_and(|active| active.id == "b"));

        layouts.update_instance("b-deck", move_to(99.0));
        release.send(()).unwrap();
        saving.join().unwrap().unwrap();

        assert_eq!(layouts.active().unwrap().instances[0].x, 99.0);
        advance(&fixture, SAVE_DEBOUNCE);
        wait_until(|| fixture.stored_instance("b", "b-deck").unwrap().x == 99.0);
    }

    #[test]
    fn a_slow_switch_is_not_overtaken_by_a_write_of_the_old_layout() {
        let fixture = paused();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.save(layout("a", true)).unwrap();
        let release = fixture.stall_writer();
        let saving = {
            let layouts = layouts.clone();
            std::thread::spawn(move || layouts.save(layout("b", true)))
        };
        wait_until(|| layouts.active().is_some_and(|active| active.id == "b"));

        layouts.update_instance("a-deck", move_to(99.0));
        advance(&fixture, SAVE_DEBOUNCE);
        release.send(()).unwrap();
        saving.join().unwrap().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        advance(&fixture, Duration::from_millis(1));

        let active: Vec<_> = layouts
            .list()
            .unwrap()
            .into_iter()
            .filter(|summary| summary.is_active)
            .map(|summary| summary.id)
            .collect();
        assert_eq!(active, ["b"]);
        assert_eq!(layouts.active().unwrap().id, "b");
    }

    #[test]
    fn flush_waits_for_a_full_writer_queue_and_then_writes() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.save(layout("main", true)).unwrap();
        layouts.update_instance("main-deck", move_to(99.0));
        let release = fixture.stall_writer();
        while fixture.db_writer.write(|_| Ok(())).is_ok() {}

        let flushing = {
            let layouts = layouts.clone();
            std::thread::spawn(move || layouts.flush())
        };
        std::thread::sleep(Duration::from_millis(100));
        assert!(!flushing.is_finished());

        release.send(()).unwrap();
        flushing.join().unwrap();
        assert_eq!(
            fixture.stored_instance("main", "main-deck").unwrap().x,
            99.0
        );
    }

    const LAYOUT_NAME: &str = "Default";

    /// The smallest workspace the first-run windows are placed for: a small app window less its
    /// header and status bar.
    const SMALL_WORKSPACE: (f64, f64) = (1000.0, 640.0);

    #[test]
    fn decks_without_a_title_get_the_letters_in_the_order_they_were_saved() {
        assert_eq!(titles_once_saved(&["", "", ""]), ["A", "B", "C"]);
    }

    #[test]
    fn a_gap_in_the_letters_is_filled_first() {
        assert_eq!(titles_once_saved(&["", "C", "A", ""]), ["B", "C", "A", "D"]);
    }

    #[test]
    fn after_z_comes_aa() {
        let titles = titles_once_saved(&[""; 28]);

        assert_eq!([&titles[0], &titles[25]], ["A", "Z"]);
        assert_eq!(titles[26..], ["AA", "AB"]);
    }

    #[test]
    fn titles_that_are_set_stay_also_when_two_decks_have_the_same() {
        assert_eq!(
            titles_once_saved(&["A", "A", "Studio deck", ""]),
            ["A", "A", "Studio deck", "B"]
        );
    }

    #[test]
    fn only_decks_get_a_letter_and_only_their_titles_take_one() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        let mut saved = layout("main", true);
        saved.instances = vec![
            instance("library", LIBRARY_MODULE_ID, ""),
            instance("jingles", LIBRARY_MODULE_ID, "A"),
            instance("deck", DECK_MODULE_ID, ""),
        ];

        layouts.save(saved).unwrap();

        assert_eq!(fixture.stored_titles("main"), ["", "A", "A"]);
    }

    #[test]
    fn two_layouts_each_have_their_own_a() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);

        layouts.save(deck_layout("main", true, &[""])).unwrap();
        layouts.save(deck_layout("other", false, &[""])).unwrap();

        assert_eq!(fixture.stored_titles("main"), ["A"]);
        assert_eq!(fixture.stored_titles("other"), ["A"]);
    }

    #[test]
    fn a_layout_from_before_opens_with_a_letter_and_the_next_save_stores_it() {
        let fixture = running();
        fixture.write_as_it_is(&deck_layout("main", true, &["", ""]));
        fixture.write_as_it_is(&deck_layout("other", false, &[""]));

        let layouts = fixture.open(Duration::from_secs(3600));

        assert_eq!(titles(&layouts.active().unwrap().instances), ["A", "B"]);
        let other = layouts.load("other").unwrap().unwrap();
        assert_eq!(titles(&other.instances), ["A"]);
        assert_eq!(fixture.stored_titles("main"), ["", ""]);

        layouts.update_instance("main-0", move_to(99.0));
        layouts.flush();

        assert_eq!(fixture.stored_titles("main"), ["A", "B"]);
    }

    #[test]
    fn an_imported_layout_keeps_its_titles_and_gets_the_missing_ones_when_saved() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        let exported = serde_json::to_string(&deck_layout("main", true, &["", "A"])).unwrap();

        let imported = Layout::import(&exported).unwrap();
        assert_eq!(titles(&imported.instances), ["", "A"]);
        layouts.save(imported.clone()).unwrap();

        assert_eq!(fixture.stored_titles(&imported.id), ["B", "A"]);
    }

    #[test]
    fn a_fresh_profile_gets_the_four_windows_with_a_letter_as_the_only_title() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);

        assert!(layouts.create_first_run_layout(LAYOUT_NAME).unwrap());

        let active = layouts.active().unwrap();
        assert_eq!(active.name, "Default");
        let windows: Vec<_> = active
            .instances
            .iter()
            .map(|instance| (instance.module_id.as_str(), instance.title.as_str()))
            .collect();
        assert_eq!(
            windows,
            [
                ("streamline.deck", "A"),
                ("streamline.library", ""),
                ("streamline.local-output", ""),
                ("streamline.encoders", ""),
            ]
        );
        let (stored, _) = fixture.stored(&active.id).unwrap();
        assert_eq!(stored, active.instances);
        assert_eq!(layouts.list().unwrap().len(), 1);
    }

    #[test]
    fn the_first_run_layout_is_the_active_one_after_a_restart() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.create_first_run_layout(LAYOUT_NAME).unwrap();
        let made = layouts.active().unwrap();
        drop(layouts);

        let restarted = fixture.open(SAVE_DEBOUNCE);

        assert_eq!(restarted.active().unwrap().id, made.id);
        assert!(!restarted.create_first_run_layout(LAYOUT_NAME).unwrap());
        assert_eq!(restarted.list().unwrap().len(), 1);
    }

    #[test]
    fn the_first_run_windows_are_inside_a_small_workspace_and_apart() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.create_first_run_layout(LAYOUT_NAME).unwrap();
        let windows = layouts.active().unwrap().instances;

        for window in &windows {
            assert!(window.x >= 0.0 && window.y >= 0.0, "{}", window.title);
            assert!(
                window.x + window.width <= SMALL_WORKSPACE.0
                    && window.y + window.height <= SMALL_WORKSPACE.1,
                "{} sticks out of the workspace",
                window.title
            );
        }
        for (index, first) in windows.iter().enumerate() {
            for second in &windows[index + 1..] {
                let apart = first.x + first.width <= second.x
                    || second.x + second.width <= first.x
                    || first.y + first.height <= second.y
                    || second.y + second.height <= first.y;
                assert!(apart, "{} covers {}", first.title, second.title);
            }
        }
        let mut z_indexes: Vec<_> = windows.iter().map(|window| window.z_index).collect();
        z_indexes.sort_unstable();
        z_indexes.dedup();
        assert_eq!(z_indexes.len(), windows.len());
    }

    #[test]
    fn a_profile_with_a_layout_gets_nothing_new() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.save(layout("mine", false)).unwrap();
        let before = fixture.stored("mine").unwrap();

        assert!(!layouts.create_first_run_layout(LAYOUT_NAME).unwrap());

        let listed = layouts.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "mine");
        assert!(layouts.active().is_none());
        assert_eq!(fixture.stored("mine").unwrap(), before);
    }

    #[test]
    fn a_profile_whose_layouts_are_gone_gets_no_first_run_layout_again() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.save(layout("mine", true)).unwrap();
        layouts.create_first_run_layout(LAYOUT_NAME).unwrap();
        fixture.run_sql("DELETE FROM layouts");
        drop(layouts);

        let restarted = fixture.open(SAVE_DEBOUNCE);

        assert!(!restarted.create_first_run_layout(LAYOUT_NAME).unwrap());
        assert!(restarted.list().unwrap().is_empty());
    }

    #[test]
    fn a_deleted_first_run_layout_does_not_come_back() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.create_first_run_layout(LAYOUT_NAME).unwrap();
        fixture.run_sql("DELETE FROM layouts");
        drop(layouts);

        let restarted = fixture.open(SAVE_DEBOUNCE);

        assert!(!restarted.create_first_run_layout(LAYOUT_NAME).unwrap());
        assert!(restarted.list().unwrap().is_empty());
        assert!(restarted.active().is_none());
    }

    /// The connections of a layout, such as `main-0 → host:master`, in the order they have.
    fn connections(layout: &Layout) -> Vec<String> {
        let edges = layout.routing.edges.iter();
        edges
            .map(|edge| format!("{} → {}", edge.from.node, edge.to.node))
            .collect()
    }

    /// The first deck on the monitor alone, by hand.
    fn first_deck_on_the_monitor(id: &str, is_active: bool) -> Layout {
        let mut layout = deck_layout(id, is_active, &["A", "B"]);
        let deck = NodeId::Module(format!("{id}-0"));
        let from = Endpoint::new(deck, routing::OUT);
        layout.routing.edges = vec![Edge {
            from: from.clone(),
            to: Endpoint::new(NodeId::Host(HostNode::Monitor), routing::IN),
            origin: Origin::Manual,
            target_kind: TargetKind::Input,
        }];
        layout.routing.manual_ports = vec![from];
        layout
    }

    #[test]
    fn a_layout_from_before_opens_with_its_decks_connected_and_the_next_save_stores_it() {
        let fixture = running();
        fixture.write_as_it_is(&deck_layout("main", true, &["A", "B"]));
        let everywhere = [
            "main-0 → host:master",
            "main-0 → host:monitor",
            "main-1 → host:master",
            "main-1 → host:monitor",
        ];

        let layouts = fixture.open(Duration::from_secs(3600));

        let active = layouts.active().unwrap();
        assert_eq!(connections(&active), everywhere);
        layouts.update_instance("main-0", move_to(99.0));
        layouts.flush();
        assert_eq!(fixture.stored_routing("main"), active.routing);
    }

    #[test]
    fn a_connection_by_hand_is_there_after_a_restart_and_its_port_is_left_alone() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts
            .save(first_deck_on_the_monitor("main", true))
            .unwrap();
        drop(layouts);

        let restarted = fixture.open(SAVE_DEBOUNCE).active().unwrap();

        assert_eq!(
            connections(&restarted),
            [
                "main-0 → host:monitor",
                "main-1 → host:master",
                "main-1 → host:monitor",
            ]
        );
        assert_eq!(restarted.routing.edges[0].origin, Origin::Manual);
    }

    #[test]
    fn a_window_that_comes_is_connected_and_one_that_goes_takes_its_connections_along() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts
            .save(first_deck_on_the_monitor("main", true))
            .unwrap();

        let added = layouts.add_instance(DECK_MODULE_ID, PLACE, "Default");
        layouts.remove_instance("main-0");
        layouts.remove_instance("main-1");
        layouts.flush();

        let active = layouts.active().unwrap();
        assert_eq!(
            connections(&active),
            [
                format!("{} → host:master", added.id),
                format!("{} → host:monitor", added.id),
            ]
        );
        assert_eq!(active.routing.manual_ports, []);
        assert_eq!(fixture.stored_routing("main"), active.routing);
    }

    #[test]
    fn a_local_output_from_before_plays_the_monitor_and_what_the_user_makes_of_it_is_kept() {
        let fixture = running();
        let mut before = layout("main", true);
        before.instances = ["main", "booth", "spare"]
            .map(|window| instance(window, LOCAL_OUTPUT_MODULE_ID, ""))
            .into();
        fixture.write_as_it_is(&before);
        let layouts = fixture.open(SAVE_DEBOUNCE);
        let mut active = layouts.active().unwrap();
        assert_eq!(
            connections(&active),
            [
                "host:monitor → main",
                "host:monitor → booth",
                "host:monitor → spare",
            ]
        );

        let input = |window: &str| Endpoint::new(NodeId::Module(window.to_owned()), routing::IN);
        active.routing.edges = vec![Edge {
            from: Endpoint::new(NodeId::Host(HostNode::Master), routing::OUT),
            to: input("booth"),
            origin: Origin::Manual,
            target_kind: TargetKind::Input,
        }];
        active.routing.manual_ports = vec![input("booth"), input("spare")];
        layouts.save(active).unwrap();
        drop(layouts);

        let layouts = fixture.open(SAVE_DEBOUNCE);
        let by_hand = ["host:master → booth", "host:monitor → main"];
        assert_eq!(connections(&layouts.active().unwrap()), by_hand);
        let copy = Layout::import(&layouts.export("main").unwrap()).unwrap();
        let [main, booth, spare] = [0, 1, 2].map(|index| copy.instances[index].id.as_str());
        let mut edges = connections(&copy);
        edges.sort();
        assert_eq!(
            edges,
            [
                format!("host:master → {booth}"),
                format!("host:monitor → {main}"),
            ]
        );
        assert!(copy.routing.manual_ports.contains(&input(spare)));
    }

    const JINGLES: &str = "com.alice.jingles";
    const MIXER: &str = "com.alice.mixer";

    /// A mixer that goes to the master, and jingles that ask for it.
    fn plugins() -> Arc<Plugins> {
        let port = |name: &str, kind, connect: Option<&str>| PluginPort {
            name: name.to_owned(),
            kind,
            connect: connect.map(|target| Connect::All(vec![target.parse().unwrap()])),
        };
        let plugin = |ports| PluginPorts {
            has_window: true,
            implements: Vec::new(),
            ports,
        };
        let jingles = plugin(vec![port("out", PortKind::Output, Some(MIXER))]);
        let mixer = plugin(vec![
            port("in", PortKind::Input, None),
            port("out", PortKind::Output, Some("host:master")),
        ]);
        let read = [(JINGLES, jingles), (MIXER, mixer)];
        let read = read.map(|(id, plugin)| (id.to_owned(), plugin));
        Arc::new(Plugins {
            installed: read.iter().map(|(id, _)| id.clone()).collect(),
            read: read.into(),
        })
    }

    /// The decks and then a window for each plugin.
    fn plugin_layout(id: &str) -> Layout {
        let mut layout = deck_layout(id, true, &["A"]);
        layout.instances.extend([
            instance(&format!("{id}-jingles"), JINGLES, ""),
            instance(&format!("{id}-mixer"), MIXER, ""),
        ]);
        layout
    }

    const WITH_PLUGINS: [&str; 4] = [
        "main-0 → host:master",
        "main-0 → host:monitor",
        "main-jingles → main-mixer",
        "main-mixer → host:master",
    ];

    #[test]
    fn the_windows_of_plugins_are_connected_once_it_is_known_what_they_ask_for() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.save(plugin_layout("main")).unwrap();
        let connected = || connections(&layouts.active().unwrap());
        assert_eq!(connected(), WITH_PLUGINS[..2]);

        assert!(layouts.set_plugins(plugins()));
        assert_eq!(connected(), WITH_PLUGINS);
        assert!(!layouts.set_plugins(plugins()));

        // What a port waits for is news too, and nothing to save.
        let mut asks_for_more = Plugins::clone(&plugins());
        let jingles = asks_for_more.read.get_mut(JINGLES).unwrap();
        let targets = [MIXER, "bus:cue"].map(|target| target.parse().unwrap());
        jingles.ports[0].connect = Some(Connect::All(targets.into()));
        let updated_at = layouts.active().unwrap().updated_at;
        assert!(layouts.set_plugins(Arc::new(asks_for_more)));
        assert_eq!(connected(), WITH_PLUGINS);
        assert_eq!(layouts.active().unwrap().updated_at, updated_at);
        layouts.set_plugins(plugins());

        layouts.remove_instance("main-mixer");
        assert_eq!(connected()[2..], ["main-jingles → host:monitor"]);
        let (layout, ports) = layouts.active_with_ports().unwrap();
        assert_eq!(layout, layouts.active().unwrap());
        assert_eq!(autoconnect::waiting(&ports)[0].targets[0].target, MIXER);
        let mixer = layouts.add_instance(MIXER, PLACE, "Default").id;
        assert_eq!(connected()[2], format!("main-jingles → {mixer}"));

        // Also in a layout that isn't the active one.
        layouts.save(layout_without_decks("other")).unwrap();
        assert_eq!(
            connections(&layouts.load("main").unwrap().unwrap())[2],
            format!("main-jingles → {mixer}")
        );
    }

    #[test]
    fn what_an_encoder_hears_is_kept_off_the_monitor_in_every_layout() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.set_plugins(listens_to_the_monitor());
        layouts.save(plugin_layout("other")).unwrap();
        layouts.save(plugin_layout("main")).unwrap();
        let to_mixer = |id: &str| {
            let layout = layouts.load(id).unwrap().unwrap();
            let to_mixer = format!("host:monitor → {id}-mixer");
            connections(&layout).contains(&to_mixer)
        };
        assert!(to_mixer("main") && to_mixer("other"));

        let nodes = ["main-mixer", "other-mixer"].map(|id| NodeId::Module(id.to_owned()));
        assert!(layouts.set_encoder_inputs(nodes.to_vec()));
        assert!(!to_mixer("main") && !to_mixer("other"));
        assert!(!layouts.set_encoder_inputs(nodes.to_vec()));
        // The plugins that are known change nothing about that.
        layouts.set_plugins(plugins());
        layouts.set_plugins(listens_to_the_monitor());
        assert!(!to_mixer("main"));

        assert!(layouts.set_encoder_inputs(Vec::new()));
        assert!(to_mixer("main") && to_mixer("other"));
    }

    /// The window of a plugin that is gone holds the one free input of the mixer, and another plugin
    /// would like to have it.
    #[test]
    fn a_window_without_its_plugin_keeps_its_place_in_the_wiring_when_the_layout_comes_back() {
        const STINGS: &str = "com.bob.stings";
        let mut known = Plugins::clone(&plugins());
        let jingles = known.read.get_mut(JINGLES).unwrap();
        let free = format!("{MIXER}?free").parse().unwrap();
        jingles.ports[0].connect = Some(Connect::All(vec![free]));
        let stings = jingles.clone();
        known.read.insert(STINGS.to_owned(), stings);
        known.installed.insert(STINGS.to_owned());
        let mut without_jingles = known.clone();
        without_jingles.read.remove(JINGLES);
        without_jingles.installed.remove(JINGLES);

        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.set_plugins(Arc::new(known));
        let mut main = plugin_layout("main");
        let last = instance("main-stings", STINGS, "");
        main.instances.push(last);
        let deck = Endpoint::new(NodeId::Module("main-0".to_owned()), routing::OUT);
        main.routing.manual_ports = vec![deck];
        layouts.save(main).unwrap();
        layouts.save(plugin_layout("other")).unwrap();
        layouts.switch_to("main").unwrap();
        let everything = [
            "main-jingles → main-mixer",
            "main-mixer → host:master",
            "main-stings → host:monitor",
        ];
        let connected = |layouts: &Layouts| {
            let active = layouts.active().unwrap();
            assert_eq!(active.id, "main");
            assert_eq!(active.routing.manual_ports.len(), 1);
            let mut connected = connections(&active);
            connected.sort();
            connected
        };
        assert_eq!(connected(&layouts), everything);

        layouts.set_plugins(Arc::new(without_jingles.clone()));
        for _ in 0..2 {
            layouts.switch_to("other").unwrap();
            layouts.switch_to("main").unwrap();
            assert_eq!(connected(&layouts), everything);
        }
        layouts.switch_to("other").unwrap();
        drop(layouts);

        // The next start of the app knows no plugin yet.
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.switch_to("main").unwrap();
        assert_eq!(connected(&layouts), everything);
        layouts.set_plugins(Arc::new(without_jingles));
        assert_eq!(connected(&layouts), everything);
    }

    /// The same plugins, with a mixer that asks for the monitor and plays for nobody else.
    fn listens_to_the_monitor() -> Arc<Plugins> {
        let mut plugins = Plugins::clone(&plugins());
        let mixer = plugins.read.get_mut(MIXER).unwrap();
        let monitor = "host:monitor".parse().unwrap();
        mixer.ports[0].connect = Some(Connect::All(vec![monitor]));
        mixer.ports[1].connect = Some(Connect::All(vec!["none".parse().unwrap()]));
        Arc::new(plugins)
    }

    #[test]
    fn a_window_has_its_module_in_the_active_layout_and_in_another_one() {
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.save(plugin_layout("other")).unwrap();
        layouts.save(plugin_layout("main")).unwrap();
        let new = layouts.add_instance(JINGLES, PLACE, "Default").id;

        for (id, module_id) in [
            ("main-mixer", Some(MIXER)),
            ("other-mixer", Some(MIXER)),
            (&new, Some(JINGLES)),
            ("gone", None),
        ] {
            assert_eq!(layouts.module_of(id).unwrap().as_deref(), module_id);
        }
    }

    #[test]
    fn the_settings_of_a_module_come_from_every_layout_and_have_what_is_not_saved_yet() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.save(layout("main", true)).unwrap();
        layouts.save(layout("other", false)).unwrap();
        drop(layouts);
        let layouts = fixture.open(Duration::from_secs(3600));

        layouts.keep_setting("main-deck", "gain", json!(1));

        let settings = layouts.settings_of(DECK_MODULE_ID).unwrap();
        assert_eq!(settings, [r#"{"gain":1}"#, "{}"]);
        let windows = layouts.windows_of(DECK_MODULE_ID).unwrap();
        let ids = windows
            .iter()
            .map(|(layout_id, window)| [layout_id, &window.id]);
        let ids: Vec<_> = ids.collect();
        assert_eq!(ids, [["main", "main-deck"], ["other", "other-deck"]]);
        assert!(layouts.settings_of(MIXER).unwrap().is_empty());
    }

    fn layout_without_decks(id: &str) -> Layout {
        deck_layout(id, true, &[])
    }

    #[test]
    fn after_a_restart_the_plugins_are_connected_as_before_and_nothing_is_saved_for_it() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.set_plugins(plugins());
        layouts.save(plugin_layout("main")).unwrap();
        let saved = layouts.active().unwrap();
        drop(layouts);

        let restarted = fixture.open(SAVE_DEBOUNCE);
        let mut connected = connections(&restarted.active().unwrap());
        connected.sort();
        assert_eq!(connected, WITH_PLUGINS);
        assert_eq!(restarted.active_with_ports().unwrap().1.len(), 1);

        restarted.set_plugins(plugins());
        assert_eq!(restarted.active().unwrap().updated_at, saved.updated_at);
        assert!(!lock(&restarted.inner.state).is_dirty());
        assert_eq!(restarted.active_with_ports().unwrap().1.len(), 4);
    }

    #[test]
    fn a_window_that_opens_while_the_plugins_change_is_there_and_connected() {
        // Enough for one to open right while the app connects the others.
        const WINDOWS: usize = 300;
        let fixture = running();
        let layouts = fixture.open(Duration::from_secs(3600));
        layouts.save(plugin_layout("main")).unwrap();
        let known = plugins();

        thread::scope(|scope| {
            let opening = scope.spawn(|| {
                for _ in 0..WINDOWS {
                    layouts.add_instance(JINGLES, PLACE, "Default");
                }
            });
            while !opening.is_finished() {
                for now in [&Arc::default(), &known] {
                    layouts.set_plugins(Arc::clone(now));
                    let active = layouts.active().unwrap();
                    let mut settled = active.clone();
                    let encoder_inputs = Arc::default();
                    settled.settle(&Surroundings {
                        plugins: Arc::clone(now),
                        encoder_inputs,
                    });
                    assert!(has_same_edges(&settled.routing, &active.routing));
                }
            }
        });

        let active = layouts.active().unwrap();
        assert_eq!(active.instances.len(), 3 + WINDOWS);
        let mixer = |edge: &&Edge| edge.to.node == NodeId::Module("main-mixer".to_owned());
        assert_eq!(
            active.routing.edges.iter().filter(mixer).count(),
            1 + WINDOWS
        );
    }

    #[test]
    fn a_copy_of_a_layout_keeps_the_connections_of_plugins_that_are_not_known() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.set_plugins(plugins());
        layouts.save(plugin_layout("main")).unwrap();
        let exported = layouts.export("main").unwrap();
        layouts.set_plugins(Arc::default());

        let copy = Layout::import(&exported).unwrap();
        layouts.save(copy.clone()).unwrap();

        let [deck, jingles, mixer] = [0, 1, 2].map(|index| copy.instances[index].id.as_str());
        let mut connected = connections(&layouts.load(&copy.id).unwrap().unwrap());
        connected.sort();
        let mut expected = [
            format!("{deck} → host:master"),
            format!("{deck} → host:monitor"),
            format!("{jingles} → {mixer}"),
            format!("{mixer} → host:master"),
        ];
        expected.sort();
        assert_eq!(connected, expected);
    }

    #[test]
    fn a_layout_with_a_loop_is_refused_and_the_one_that_plays_stays() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts.save(layout("main", true)).unwrap();
        let mut looped = first_deck_on_the_monitor("other", true);
        let edge = |from: HostNode, to: HostNode| Edge {
            from: Endpoint::new(NodeId::Host(from), routing::OUT),
            to: Endpoint::new(NodeId::Host(to), routing::IN),
            origin: Origin::Manual,
            target_kind: TargetKind::Input,
        };
        looped.routing.edges.extend([
            edge(HostNode::Master, HostNode::Monitor),
            edge(HostNode::Monitor, HostNode::Master),
        ]);

        let refused = layouts.save(looped.clone()).unwrap_err();

        assert!(matches!(refused, LayoutError::InvalidRouting(_)));
        assert!(refused.to_string().contains("loop: host:"), "{refused}");
        assert_eq!(layouts.active().unwrap().id, "main");
        assert_eq!(fixture.stored("other"), None);

        // One that got into the database in another way opens as the app would connect it.
        fixture.write_as_it_is(&looped);
        let opened = layouts.load("other").unwrap().unwrap();
        assert_eq!(connections(&opened).len(), 4);
        assert_eq!(opened.routing.manual_ports, []);
    }

    #[test]
    fn an_exported_layout_has_its_routing_and_the_copy_the_same_one_between_its_own_windows() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        layouts
            .save(first_deck_on_the_monitor("main", true))
            .unwrap();

        let imported = Layout::import(&layouts.export("main").unwrap()).unwrap();
        layouts.save(imported.clone()).unwrap();

        let copy = layouts.load(&imported.id).unwrap().unwrap();
        let [first, second] = [0, 1].map(|index| copy.instances[index].id.clone());
        assert_eq!(
            connections(&copy),
            [
                format!("{first} → host:monitor"),
                format!("{second} → host:master"),
                format!("{second} → host:monitor"),
            ]
        );
        assert_eq!(
            copy.routing.manual_ports,
            [Endpoint::new(NodeId::Module(first), routing::OUT)]
        );
    }

    #[test]
    fn an_export_with_a_routing_that_can_not_be_played_is_refused() {
        let mut exported = json!(first_deck_on_the_monitor("main", true));
        let params = json!({"lowDb": 1e39, "midDb": 0, "highDb": 0});
        exported["routing"]["nodes"] = json!([{"id": "x", "kind": "eq", "params": params}]);

        let refused = Layout::import(&exported.to_string()).unwrap_err();

        assert!(matches!(refused, LayoutError::InvalidRouting(_)));
        assert!(refused.to_string().contains("lowDb"), "{refused}");
    }

    #[test]
    fn an_export_from_before_the_routing_imports_and_gets_its_decks_connected() {
        let fixture = running();
        let layouts = fixture.open(SAVE_DEBOUNCE);
        let mut exported = json!(deck_layout("main", true, &["A"]));
        exported.as_object_mut().unwrap().remove("routing");

        let imported = Layout::import(&exported.to_string()).unwrap();
        layouts.save(imported.clone()).unwrap();

        let copy = layouts.load(&imported.id).unwrap().unwrap();
        let deck = &copy.instances[0].id;
        assert_eq!(
            connections(&copy),
            [
                format!("{deck} → host:master"),
                format!("{deck} → host:monitor"),
            ]
        );
    }
}
