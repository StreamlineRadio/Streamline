//! Layouts v1: named layouts and the module windows in them, kept in SQLite.
//!
//! The active layout is also held in memory, restored when the app starts. Window geometry
//! changes patch that copy and are written to the database once nothing has changed for
//! [`SAVE_DEBOUNCE`], so a drag does not write on every move. The database copy is the
//! only one that survives a restart, so [`Layouts::flush`] writes a pending change at shutdown.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use specta::Type;
use specta_typescript::Number;
use streamline_db::{Connection, Writer};
use tokio::runtime::Handle;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use uuid::Uuid;

pub use streamline_db::module_instances::ModuleInstance;

/// How long the active layout must stay unchanged before it is written to the database.
pub const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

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

/// The fields of a module window to change. A field left out stays as it is.
#[derive(Debug, Default, Clone, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InstancePatch {
    pub title: Option<String>,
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
    #[error("the database failed: {0}")]
    Db(String),
}

impl From<streamline_db::Error> for LayoutError {
    fn from(err: streamline_db::Error) -> Self {
        LayoutError::Db(err.to_string())
    }
}

impl Layout {
    /// Reads a layout export and gives the layout and every module window a new id, so the copy
    /// can be saved next to the original. It is inactive, and made now. The caller saves it.
    pub fn import(json: &str) -> Result<Layout, LayoutError> {
        let mut layout: Layout =
            serde_json::from_str(json).map_err(|err| LayoutError::InvalidJson(err.to_string()))?;
        let now = now_millis();
        layout.id = new_id();
        layout.is_active = false;
        layout.created_at = now;
        layout.updated_at = now;
        for instance in &mut layout.instances {
            instance.id = new_id();
        }
        Ok(layout)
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

    fn from_rows(row: streamline_db::layouts::Layout, instances: Vec<ModuleInstance>) -> Layout {
        Layout {
            id: row.id,
            name: row.name,
            is_active: row.is_active,
            created_at: row.created_at,
            updated_at: row.updated_at,
            instances,
        }
    }
}

impl InstancePatch {
    fn apply(self, instance: &mut ModuleInstance) {
        if let Some(title) = self.title {
            instance.title = title;
        }
        if let Some(settings_json) = self.settings_json {
            instance.settings_json = settings_json;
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
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    active: Option<Layout>,
    save_timer: Option<JoinHandle<()>>,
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
            Some(row) => read(&mut db_reader, &row.id)?,
            None => None,
        };
        Ok(Layouts {
            inner: Arc::new(Inner {
                db_writer,
                db_reader: Mutex::new(db_reader),
                runtime,
                debounce,
                state: Mutex::new(State {
                    active,
                    save_timer: None,
                }),
            }),
        })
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

    /// The layout with this id and its module windows. For the active layout that is the copy
    /// in memory, which may be ahead of the database.
    pub fn load(&self, id: &str) -> Result<Option<Layout>, LayoutError> {
        if let Some(active) = self.active().filter(|active| active.id == id) {
            return Ok(Some(active));
        }
        read(&mut lock(&self.inner.db_reader), id)
    }

    pub fn active(&self) -> Option<Layout> {
        lock(&self.inner.state).active.clone()
    }

    /// Writes the layout and replaces its module windows, and waits for the commit. The host
    /// sets `updated_at`. Saving an active layout makes it the active one, in memory too.
    ///
    /// The copy in memory changes when the write is queued, so a write the database refuses
    /// leaves it ahead of the database, like a change still waiting out its debounce.
    pub fn save(&self, mut layout: Layout) -> Result<(), LayoutError> {
        layout.updated_at = now_millis();
        let committed = {
            let mut state = lock(&self.inner.state);
            let committed = self.inner.queue_write(&layout)?;
            if layout.is_active {
                state.active = Some(layout);
            } else if state
                .active
                .as_ref()
                .is_some_and(|active| active.id == layout.id)
            {
                state.active = None;
            }
            committed
        };
        committed_result(committed.blocking_recv())
    }

    /// Changes one module window of the active layout and schedules a save. Does nothing
    /// without an active layout, or when it has no such window.
    pub fn update_instance(&self, instance_id: &str, patch: InstancePatch) {
        let mut state = lock(&self.inner.state);
        let state = &mut *state;
        let Some(layout) = state.active.as_mut() else {
            return;
        };
        let Some(instance) = layout
            .instances
            .iter_mut()
            .find(|instance| instance.id == instance_id)
        else {
            return;
        };
        patch.apply(instance);
        layout.updated_at = now_millis();
        if let Some(waiting) = state.save_timer.take() {
            waiting.abort();
        }
        let inner = Arc::clone(&self.inner);
        state.save_timer = Some(self.inner.runtime.spawn(async move {
            tokio::time::sleep(inner.debounce).await;
            if let Err(err) = inner.save_active().await {
                tracing::warn!(%err, "cannot save the layout");
            }
        }));
    }

    /// The layout as pretty-printed JSON, including its module windows.
    pub fn export(&self, id: &str) -> Result<String, LayoutError> {
        let layout = self
            .load(id)?
            .ok_or_else(|| LayoutError::NotFound(id.to_owned()))?;
        Ok(serde_json::to_string_pretty(&layout).expect("a layout is valid JSON"))
    }

    /// Writes a change that is still waiting out its debounce, and waits for the commit.
    pub fn flush(&self) {
        let queued = {
            let mut state = lock(&self.inner.state);
            let waiting = state
                .save_timer
                .take()
                .filter(|waiting| !waiting.is_finished());
            waiting.zip(state.active.as_ref()).map(|(waiting, active)| {
                waiting.abort();
                self.inner.queue_write(active)
            })
        };
        let committed =
            queued.map(|queued| queued.and_then(|queued| committed_result(queued.blocking_recv())));
        if let Some(Err(err)) = committed {
            tracing::warn!(%err, "cannot save the layout");
        }
    }
}

impl Inner {
    /// Writes the active layout, if there is one. A refused write is dropped: the layout stays
    /// in memory, and the next change or save writes it again.
    async fn save_active(&self) -> Result<(), LayoutError> {
        let queued = {
            let state = lock(&self.state);
            state.active.as_ref().map(|active| self.queue_write(active))
        };
        match queued {
            Some(queued) => committed_result(queued?.await),
            None => Ok(()),
        }
    }

    /// Queues the write and returns at once. Callers hold the state lock while they queue and
    /// change the active layout, so writes reach the writer in the order the state changed.
    fn queue_write(&self, layout: &Layout) -> Result<Committed, LayoutError> {
        let row = layout.row();
        let instances = layout.instances.clone();
        Ok(self.db_writer.write(move |conn| {
            streamline_db::layouts::save(conn, &row)?;
            streamline_db::module_instances::replace(conn, &row.id, &instances)
        })?)
    }
}

fn committed_result(
    received: Result<Result<(), streamline_db::Error>, oneshot::error::RecvError>,
) -> Result<(), LayoutError> {
    Ok(received.map_err(|_| streamline_db::Error::WriterStopped)??)
}

/// A layout and its module windows, read in one transaction so they belong together.
fn read(conn: &mut Connection, id: &str) -> Result<Option<Layout>, LayoutError> {
    let transaction = conn.transaction().map_err(streamline_db::Error::from)?;
    let Some(row) = streamline_db::layouts::get(&transaction, id)? else {
        return Ok(None);
    };
    let instances = streamline_db::module_instances::list(&transaction, id)?;
    Ok(Some(Layout::from_rows(row, instances)))
}

fn new_id() -> String {
    Uuid::new_v4().to_string()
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
    use std::path::PathBuf;
    use std::time::Instant;

    use serde_json::Value;
    use streamline_db::{layouts, module_instances};
    use tempfile::TempDir;

    use super::*;

    /// A database on disk with the writer in front of it, and a runtime for the debounce.
    struct Fixture {
        _dir: TempDir,
        path: PathBuf,
        db_writer: Arc<Writer>,
        runtime: tokio::runtime::Runtime,
    }

    impl Fixture {
        fn new(runtime: tokio::runtime::Runtime) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("streamline.db");
            let db_writer = Arc::new(Writer::spawn(streamline_db::open(&path).unwrap()));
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
            instances: vec![instance(&format!("{id}-deck"), "deck", "A")],
        }
    }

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
        layouts.save(layout("main", false)).unwrap();
        let mut copy = layout("copy", false);
        copy.instances = layout("main", false).instances;

        let refused = layouts.save(copy);

        assert!(matches!(refused, Err(LayoutError::Db(_))), "{refused:?}");
        assert_eq!(layouts.load("copy").unwrap(), None);
        assert_eq!(
            layouts.load("main").unwrap().unwrap().instances,
            layout("main", false).instances
        );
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
        assert_eq!(exported["instances"][0]["moduleId"], "deck");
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
                title: Some("B".to_string()),
                ..InstancePatch::default()
            },
        );

        let active = layouts.active().unwrap();
        assert_eq!(
            active.instances[0],
            ModuleInstance {
                x: 99.0,
                title: "B".to_string(),
                ..instance("main-deck", "deck", "A")
            }
        );
        assert_eq!(active.instances[1], instance("other", "queue", "Queue"));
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
        let (_, saved_at) = fixture.stored("main").unwrap();
        std::thread::sleep(Duration::from_millis(5));

        layouts.flush();

        assert_eq!(fixture.stored("main").unwrap().1, saved_at);
    }
}
