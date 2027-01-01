//! The commands of `streamline:library@1`, for the modules that read and change the library. The app
//! does them itself, for its one instance: the library that the Library windows show too. A change
//! goes through the same code as one in those windows, so they show it at once.
//!
//! A module can be as busy as it likes without holding up the user or another module. Modules read
//! on a connection of their own, in turns. Each has its own queue for reads and one for changes, so
//! only its own commands wait for a slow disk, and when a queue is full only that module hears
//! `busy`.
//!
//! What a module waits for doesn't outlive it. When its instance ends, or the app quits, the changes
//! and adds of it that wait are dropped, and the one that runs is finished.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use streamline_db::songs::{self, Song};
use streamline_db::{Connection, folders};
use streamline_library::{
    ImportError, ImportRequest, Item, LIBRARY_INSTANCE, Library, PAGE_SIZE, PickedPath,
    SearchQuery, Spot, read_page,
};
use streamline_plugin_api::interfaces;
use streamline_plugin_host::{AppAnswer, AppCommand, CommandError, Modules, Sender};
use tokio::sync::{mpsc, oneshot};

use crate::decks::Decks;
use crate::library::{
    DeleteProblem, MAX_FOLDER_NAME_CHARS, MAX_SEARCH_CHARS, PathProblem, checked_paths, cut,
    delete_files, problem_with, spelling, title_of,
};

/// The most commands of a module that wait in each of its queues.
const MAX_WAITING: usize = 16;

/// The most adds of a module that run or wait.
const MAX_ADDS: usize = 8;

/// The most songs to look up or to delete the files of with one command, and the most paths to add.
const MAX_SONGS: usize = PAGE_SIZE as usize;

/// The most songs to take out of the library with one command, and the most entries to add, to move or
/// to remove.
const MAX_CHANGED: usize = 1_000;

/// The text of a tag is cut to this many characters, so a page with long ones still fits in what a
/// module can get.
const MAX_TAG_CHARS: usize = 1_000;

/// The longest pause after a change. See [`do_changes`].
const MAX_PAUSE: Duration = Duration::from_millis(250);

/// The commands with their arguments. `crates/plugin-api/wit/interfaces/library.wit` says what they
/// do.
#[derive(Debug, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum LibraryCommand {
    ReadList {
        query: ListQuery,
    },
    FindSongs {
        songs: Vec<SongRef>,
    },
    AddFiles {
        request: AddRequest,
    },
    StopAdding {
        import_id: u64,
    },
    RemoveSongs {
        songs: Vec<String>,
    },
    DeleteFiles {
        songs: Vec<String>,
        permanently: bool,
    },
    CreateFolder {
        name: String,
        parent_id: Option<String>,
    },
    RenameFolder {
        folder_id: String,
        name: String,
    },
    MoveFolder {
        request: MoveFolderRequest,
    },
    DeleteFolder {
        folder_id: String,
    },
    AddEntries {
        request: AddEntriesRequest,
    },
    MoveEntries {
        request: MoveEntriesRequest,
    },
    RemoveEntries {
        folder_id: String,
        entries: Vec<u64>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListQuery {
    folder_id: String,
    text: Option<String>,
    offset: u32,
    limit: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
enum SongRef {
    Id(String),
    Path(String),
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AddRequest {
    paths: Vec<PathBuf>,
    folder_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MoveFolderRequest {
    folder_id: String,
    parent_id: Option<String>,
    before_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AddEntriesRequest {
    folder_id: String,
    songs: Vec<String>,
    before_id: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MoveEntriesRequest {
    from_folder_id: String,
    entries: Vec<u64>,
    to_folder_id: String,
    before_id: Option<u64>,
}

#[derive(Serialize)]
struct SongValue {
    id: String,
    title: String,
    artist: Option<String>,
    album: Option<String>,
    duration: Option<f64>,
    path: String,
    missing: bool,
}

impl From<Song> for SongValue {
    fn from(song: Song) -> Self {
        let tag = |text: String| cut(&text, MAX_TAG_CHARS);
        Self {
            title: tag(title_of(&song)),
            id: song.id,
            artist: song.artist.map(tag),
            album: song.album.map(tag),
            duration: song.duration_sec,
            path: song.path,
            missing: song.missing,
        }
    }
}

type Read = Box<dyn FnOnce(&Connection) + Send>;
type Change = Box<dyn FnOnce() + Send>;

/// Where the commands of modules come in.
pub struct Desk {
    library: Arc<Library>,
    decks: Option<Arc<Decks>>,
    /// Who waits for it the longest gets it first, so every module gets its turn.
    reader: Arc<tokio::sync::Mutex<Connection>>,
    /// By the id of the module.
    queues: Mutex<HashMap<String, Queues>>,
    changing: Arc<Changing>,
}

/// Whether modules may change the library.
#[derive(Default)]
struct Changing {
    is_over: AtomicBool,
    /// Read by each change that runs.
    running: RwLock<()>,
}

impl Changing {
    /// Does a change for an instance, or answers `unavailable` when it is too late for that.
    fn run(
        &self,
        sender: &Sender,
        change: impl FnOnce() -> Result<Value, CommandError>,
    ) -> Result<Value, CommandError> {
        let _running = self.running.read().unwrap_or_else(PoisonError::into_inner);
        if self.is_over.load(Ordering::Acquire) || !sender.runs() {
            return Err(CommandError::Unavailable);
        }
        change()
    }

    /// Lets no change begin any more, and waits for those that run.
    fn end(&self) {
        self.is_over.store(true, Ordering::Release);
        drop(self.running.write().unwrap_or_else(PoisonError::into_inner));
    }
}

/// Those of one module. They are done one at a time, in the order in which they came.
#[derive(Clone)]
struct Queues {
    reads: mpsc::Sender<Read>,
    changes: mpsc::Sender<Change>,
    /// The adds of the module that ran or waited the last time that it added something.
    adds: Arc<Mutex<Vec<Add>>>,
    changing: Arc<Changing>,
}

struct Add {
    import_id: i64,
    /// Drops the add when the instance that asked for it ends.
    until_end: tauri::async_runtime::JoinHandle<()>,
}

/// Lets modules read and change the library, and then puts it in the store: a module sends its first
/// command once it sees the library there. `reader` is a connection for modules alone. A song in one
/// of the decks keeps its file.
pub fn provide(
    modules: &Modules,
    library: Arc<Library>,
    decks: Option<Arc<Decks>>,
    reader: Connection,
) -> Result<Arc<Desk>, streamline_db::Error> {
    let desk = Arc::new(Desk {
        library: Arc::clone(&library),
        decks,
        reader: Arc::new(tokio::sync::Mutex::new(reader)),
        queues: Mutex::default(),
        changing: Arc::default(),
    });
    modules.do_commands_of(interfaces::LIBRARY, {
        let desk = Arc::clone(&desk);
        move |command| {
            desk.start(command)
                .unwrap_or_else(|refusal| Box::pin(async { Err(refusal) }))
        }
    });
    library.publish()?;
    Ok(desk)
}

impl Desk {
    /// For when the app quits: finishes the changes that run, and drops the changes and adds that
    /// wait. No change of a module begins after this.
    pub fn close(&self) {
        self.changing.end();
        let queues = self.queues.lock().unwrap_or_else(PoisonError::into_inner);
        for queues in queues.values() {
            let adds = queues.adds.lock().unwrap_or_else(PoisonError::into_inner);
            for add in adds.iter() {
                drop_add(&self.library, add.import_id);
            }
        }
    }

    fn start(&self, command: AppCommand<'_>) -> Result<AppAnswer, CommandError> {
        if command.instance != LIBRARY_INSTANCE {
            return Err(CommandError::Unavailable);
        }
        let sender = command.sender;
        let queues = self.queues_of(sender.module_id());
        let library = Arc::clone(&self.library);
        match read(command.name, command.arguments)? {
            LibraryCommand::ReadList { query } => queues.read(move |conn| read_list(conn, query)),
            LibraryCommand::FindSongs { songs } => {
                at_most(MAX_SONGS, &songs)?;
                queues.read(move |conn| find_songs(conn, songs))
            }
            LibraryCommand::AddFiles { request } => {
                at_most(MAX_SONGS, &request.paths)?;
                let adds = Arc::clone(&queues.adds);
                let added_by = sender.clone();
                queues.change(sender, move || {
                    add_files(&library, &adds, added_by, request)
                })
            }
            LibraryCommand::StopAdding { import_id } => {
                let Ok(import_id) = i64::try_from(import_id) else {
                    return Ok(Box::pin(async { Ok(Value::Null) }));
                };
                queues.change(sender, move || {
                    library.stop_import(import_id).map_err(refusal)?;
                    Ok(Value::Null)
                })
            }
            LibraryCommand::RemoveSongs { songs } => {
                at_most(MAX_CHANGED, &songs)?;
                queues.change(sender, move || {
                    library
                        .remove_from_library_for_module(&songs)
                        .map_err(refusal)?;
                    Ok(Value::Null)
                })
            }
            LibraryCommand::DeleteFiles { songs, permanently } => {
                at_most(MAX_SONGS, &songs)?;
                let decks = self.decks.clone();
                let module_id = sender.module_id().to_owned();
                queues.change(sender, move || {
                    let outcome = delete(&library, decks.as_deref(), &songs, permanently)?;
                    let deleted = outcome.deleted.len();
                    tracing::info!(module = %module_id, deleted, "a module deleted files");
                    Ok(json!(outcome))
                })
            }
            LibraryCommand::CreateFolder { name, parent_id } => queues.change(sender, move || {
                let name = cut(&name, MAX_FOLDER_NAME_CHARS);
                let folder_id = library
                    .create_folder_for_module(parent_id.as_deref(), &name)
                    .map_err(refusal)?;
                Ok(json!(folder_id))
            }),
            LibraryCommand::RenameFolder { folder_id, name } => queues.change(sender, move || {
                let name = cut(&name, MAX_FOLDER_NAME_CHARS);
                library
                    .rename_folder_for_module(&folder_id, &name)
                    .map_err(refusal)?;
                Ok(Value::Null)
            }),
            LibraryCommand::MoveFolder { request } => queues.change(sender, move || {
                library
                    .move_folder_for_module(
                        &request.folder_id,
                        request.parent_id.as_deref(),
                        request.before_id.as_deref(),
                    )
                    .map_err(refusal)?;
                Ok(Value::Null)
            }),
            LibraryCommand::DeleteFolder { folder_id } => {
                let module_id = sender.module_id().to_owned();
                queues.change(sender, move || {
                    library
                        .delete_folder_for_module(&folder_id)
                        .map_err(refusal)?;
                    tracing::info!(module = %module_id, folder_id, "a module deleted a folder");
                    Ok(Value::Null)
                })
            }
            LibraryCommand::AddEntries { request } => {
                at_most(MAX_CHANGED, &request.songs)?;
                queues.change(sender, move || {
                    let spot = spot_before(request.before_id);
                    let entry_ids = library
                        .add_songs(&request.folder_id, &request.songs, spot)
                        .map_err(refusal)?;
                    Ok(json!(entry_ids))
                })
            }
            LibraryCommand::MoveEntries { request } => {
                at_most(MAX_CHANGED, &request.entries)?;
                queues.change(sender, move || move_entries(&library, &request))
            }
            LibraryCommand::RemoveEntries { folder_id, entries } => {
                at_most(MAX_CHANGED, &entries)?;
                queues.change(sender, move || {
                    let entry_ids: Vec<i64> = entries.into_iter().filter_map(row_id).collect();
                    library
                        .remove_entries_for_module(&folder_id, &entry_ids)
                        .map_err(refusal)?;
                    Ok(Value::Null)
                })
            }
        }
    }

    fn queues_of(&self, module_id: &str) -> Queues {
        let mut queues = self.queues.lock().unwrap_or_else(PoisonError::into_inner);
        let queues = queues.entry(module_id.to_owned()).or_insert_with(|| {
            let (reads, waiting_reads) = mpsc::channel(MAX_WAITING);
            let (changes, waiting_changes) = mpsc::channel(MAX_WAITING);
            tauri::async_runtime::spawn(do_reads(waiting_reads, Arc::clone(&self.reader)));
            tauri::async_runtime::spawn(do_changes(waiting_changes));
            Queues {
                reads,
                changes,
                adds: Arc::default(),
                changing: Arc::clone(&self.changing),
            }
        });
        queues.clone()
    }
}

impl Queues {
    fn read(
        &self,
        read: impl FnOnce(&Connection) -> Result<Value, CommandError> + Send + 'static,
    ) -> Result<AppAnswer, CommandError> {
        let (sender, answer) = oneshot::channel();
        let read = move |conn: &Connection| {
            let _ = sender.send(read(conn));
        };
        self.reads
            .try_send(Box::new(read))
            .map_err(|_| CommandError::Busy)?;
        Ok(answer_of(answer))
    }

    fn change(
        &self,
        sender: Sender,
        change: impl FnOnce() -> Result<Value, CommandError> + Send + 'static,
    ) -> Result<AppAnswer, CommandError> {
        let (answered, answer) = oneshot::channel();
        let changing = Arc::clone(&self.changing);
        let change = move || {
            let _ = answered.send(changing.run(&sender, change));
        };
        self.changes
            .try_send(Box::new(change))
            .map_err(|_| CommandError::Busy)?;
        Ok(answer_of(answer))
    }
}

/// The command runs also when nobody waits for this. There is no answer when it panicked.
fn answer_of(answer: oneshot::Receiver<Result<Value, CommandError>>) -> AppAnswer {
    Box::pin(async { answer.await.unwrap_or_else(|_| Err(failed("internal"))) })
}

async fn do_reads(mut reads: mpsc::Receiver<Read>, reader: Arc<tokio::sync::Mutex<Connection>>) {
    while let Some(read) = reads.recv().await {
        let conn = Arc::clone(&reader).lock_owned().await;
        run(move || read(&conn)).await;
    }
}

/// There is one writer, so a change of the user waits for the one that runs. After each change of a
/// module comes a pause of the same length, in which the others get their turn.
async fn do_changes(mut changes: mpsc::Receiver<Change>) {
    while let Some(change) = changes.recv().await {
        let started = Instant::now();
        run(change).await;
        tokio::time::sleep(started.elapsed().min(MAX_PAUSE)).await;
    }
}

/// Off the async threads, because it reads the disk or waits for the writer.
async fn run(work: impl FnOnce() + Send + 'static) {
    if let Err(err) = tauri::async_runtime::spawn_blocking(work).await {
        tracing::error!(?err, "the library work for a module panicked");
    }
}

fn read(command: &str, arguments: Value) -> Result<LibraryCommand, CommandError> {
    serde_json::from_value(json!({command: arguments})).map_err(|err| CommandError::WrongPayload {
        problem: err.to_string(),
    })
}

fn at_most<T>(most: usize, given: &[T]) -> Result<(), CommandError> {
    if given.len() <= most {
        Ok(())
    } else {
        Err(failed("tooMany"))
    }
}

fn read_list(conn: &Connection, query: ListQuery) -> Result<Value, CommandError> {
    folders::get(conn, &query.folder_id)
        .map_err(refusal)?
        .ok_or_else(|| failed("folderGone"))?;
    let page = read_page(
        conn,
        &SearchQuery {
            folder_id: query.folder_id,
            text: cut(&query.text.unwrap_or_default(), MAX_SEARCH_CHARS),
            offset: query.offset,
            limit: query.limit.unwrap_or(PAGE_SIZE),
        },
    )
    .map_err(refusal)?;
    let entry = |item: Item| json!({"id": item.entry_id, "song": SongValue::from(item.song)});
    let entries: Vec<Value> = page.items.into_iter().map(entry).collect();
    Ok(json!({"entries": entries, "total": page.total}))
}

fn find_songs(conn: &Connection, songs: Vec<SongRef>) -> Result<Value, CommandError> {
    let found = songs.into_iter().map(|song| {
        let song = match song {
            SongRef::Id(song_id) => songs::get_many(conn, &[song_id])?.pop(),
            SongRef::Path(path) => songs::library_at(conn, &spelling(Path::new(&path)))?,
        };
        Ok(song.map(SongValue::from))
    });
    let found: Vec<_> = found.collect::<Result<_, _>>().map_err(refusal)?;
    Ok(json!(found))
}

/// The id as the database has it. One that is too large for that is of no entry.
fn row_id(entry_id: u64) -> Option<i64> {
    i64::try_from(entry_id).ok()
}

fn spot_before(entry_id: Option<u64>) -> Spot {
    entry_id.and_then(row_id).map_or(Spot::Bottom, Spot::Before)
}

/// Answers with the ids that the entries have now, in the order of the request.
fn move_entries(library: &Library, request: &MoveEntriesRequest) -> Result<Value, CommandError> {
    let entry_ids: Vec<Option<i64>> = request.entries.iter().copied().map(row_id).collect();
    let known: Vec<i64> = entry_ids.iter().copied().flatten().collect();
    let moved = library
        .move_entries_for_module(
            &request.from_folder_id,
            &known,
            &request.to_folder_id,
            spot_before(request.before_id),
        )
        .map_err(refusal)?;
    let now: HashMap<i64, i64> = moved
        .into_iter()
        .map(|entry| (entry.before, entry.after))
        .collect();
    let new_ids: Vec<Option<&i64>> = entry_ids
        .iter()
        .map(|entry_id| now.get(entry_id.as_ref()?))
        .collect();
    Ok(json!(new_ids))
}

/// Nobody handed the paths over, so they are checked like the ones of a drop and have to be whole.
fn add_files(
    library: &Arc<Library>,
    adds: &Mutex<Vec<Add>>,
    sender: Sender,
    request: AddRequest,
) -> Result<Value, CommandError> {
    let mut adds = adds.lock().unwrap_or_else(PoisonError::into_inner);
    adds.retain(|add| {
        let is_there = library.has_import(add.import_id);
        if !is_there {
            add.until_end.abort();
        }
        is_there
    });
    if adds.len() >= MAX_ADDS {
        return Err(CommandError::Busy);
    }
    let (whole, relative): (Vec<_>, Vec<_>) =
        request.paths.into_iter().partition(|path| is_whole(path));
    let mut refused: Vec<Value> = relative
        .iter()
        .map(|path| json!({"path": path, "reason": "relative"}))
        .collect();
    let (paths, skipped) = checked_paths(whole);
    refused.extend(skipped.iter().map(|path| json!(path)));
    let import_id = import(library, &request.folder_id, paths, &mut refused)?;
    if let Some(import_id) = import_id {
        let library = Arc::clone(library);
        let until_end = tauri::async_runtime::spawn(async move {
            sender.ended().await;
            run(move || drop_add(&library, import_id)).await;
        });
        adds.push(Add {
            import_id,
            until_end,
        });
    }
    Ok(json!({"importId": import_id, "refused": refused}))
}

fn drop_add(library: &Library, import_id: i64) {
    if let Err(err) = library.drop_waiting_import(import_id) {
        tracing::warn!(%err, "an add of a module that ended comes back at the next start");
    }
}

/// Adds paths that were fine a moment ago. One that isn't any more is refused, and the others go in.
fn import(
    library: &Library,
    folder_id: &str,
    mut paths: Vec<String>,
    refused: &mut Vec<Value>,
) -> Result<Option<i64>, CommandError> {
    while !paths.is_empty() {
        let added = library.import(ImportRequest {
            by_module: true,
            target_folder_id: folder_id.to_owned(),
            before_entry_id: None,
            keep_subfolders: false,
            as_folders: false,
            folder_line: None,
            paths: paths
                .iter()
                .map(|path| PickedPath {
                    path: path.clone(),
                    choice: None,
                })
                .collect(),
        });
        match added {
            Ok(import_id) => return Ok(Some(import_id)),
            Err(ImportError::Unreadable { path, .. }) => {
                let reason = problem_with(Path::new(&path)).unwrap_or(PathProblem::Unreadable);
                paths.retain(|other| *other != path);
                refused.push(json!({"path": path, "reason": reason}));
            }
            Err(ImportError::QueueFull(_)) => return Err(CommandError::Busy),
            Err(ImportError::Db(err)) => return Err(refusal(err)),
        }
    }
    Ok(None)
}

/// Whether it says where the file is without anything else, and without `..`, which would give one
/// file two paths.
fn is_whole(path: &Path) -> bool {
    path.is_absolute()
        && !path
            .components()
            .any(|component| component == Component::ParentDir)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DeleteOutcome {
    deleted: Vec<String>,
    failed: Vec<Value>,
    removal_failed: bool,
}

fn delete(
    library: &Library,
    decks: Option<&Decks>,
    song_ids: &[String],
    permanently: bool,
) -> Result<DeleteOutcome, CommandError> {
    let songs = library.items(song_ids).map_err(refusal)?;
    let report = delete_files(library, decks, &songs, permanently, true).map_err(refusal)?;
    let unknown = song_ids
        .iter()
        .filter(|song_id| !songs.iter().any(|song| song.id == **song_id))
        .map(|song_id| json!({"song": song_id, "reason": "unknownSong"}));
    let kept = report
        .failed
        .into_iter()
        .map(|(song_id, failure)| json!({"song": song_id, "reason": DeleteProblem::from(failure)}));
    Ok(DeleteOutcome {
        failed: unknown.chain(kept).collect(),
        deleted: report.deleted,
        removal_failed: report.removal_failed,
    })
}

fn failed(reason: &str) -> CommandError {
    CommandError::Failed {
        reason: reason.to_owned(),
    }
}

fn refusal(err: streamline_db::Error) -> CommandError {
    use streamline_db::Error;
    match err {
        Error::WriterFull => CommandError::Busy,
        Error::FolderNotFound => failed("folderGone"),
        Error::FolderNameTaken | Error::FolderNameOfAllMedia => failed("nameTaken"),
        Error::FolderNameEmpty => failed("nameEmpty"),
        Error::FolderIntoItself => failed("intoItself"),
        Error::AllMediaFixed | Error::AlreadyInLibrary => failed("allMedia"),
        Error::FolderTooDeep => failed("tooDeep"),
        Error::FolderTreeTooLarge => failed("treeTooLarge"),
        Error::TooManyFolders => failed("tooManyFolders"),
        err => {
            tracing::error!(%err, "the library couldn't do a command of a module");
            failed("internal")
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::iter;
    use std::sync::mpsc as std_mpsc;

    use serde_json::Map;
    use streamline_core::pool::BackgroundPool;
    use streamline_core::store::StoreMessage;
    use streamline_db::folders::ALL_MEDIA;
    use streamline_db::{Error, Writer, folder_entries, pending_imports, song_id};
    use streamline_library::{LIBRARY_INTERFACE, ReadGate, SortDirection, SortField};
    use streamline_plugin_api::{InterfaceSchema, Manifest};
    use streamline_plugin_host::{
        CompileCache, CompileProgram, Limits, LoadError, ModuleRuntime, test_hooks,
    };
    use streamline_sdk::{library, state};
    use streamline_test_module::{BACKGROUND_WASM, LIBRARIAN_WASM};
    use tempfile::TempDir;

    use super::*;
    use crate::decks::tests::{Rig, read_with_the_sdk};

    const LIBRARIAN: &str = "test:librarian@1";
    /// Only for what hangs. Adds run at low priority, so on a busy machine they take a while.
    const WAIT: Duration = Duration::from_secs(60);
    /// The instances of two plugins of different makers.
    const PLUGIN: &str = "librarian-1";
    const OTHER_PLUGIN: &str = "other-1";
    /// The commands that `read` is enough for. Every other one of the library, also one that comes
    /// later, needs `control`.
    const ONLY_READS: [&str; 2] = ["readList", "findSongs"];

    /// The library with the decks, in a folder of its own, and two plugins that require it.
    struct Shop {
        runtime: tokio::runtime::Runtime,
        modules: Arc<Modules>,
        module_runtime: ModuleRuntime,
        library: Arc<Library>,
        writer: Arc<Writer>,
        read_gate: Arc<ReadGate>,
        desk: Option<Arc<Desk>>,
        /// A song that loads stays on its way into its deck.
        decks: Rig,
        music: PathBuf,
        pool: BackgroundPool,
        dir: TempDir,
    }

    impl Shop {
        fn new() -> Self {
            let mut shop = Self::before_the_library();
            shop.provide();
            shop
        }

        /// The plugins run already, as they can when the app starts.
        fn before_the_library() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let music = dir.path().join("music");
            fs::create_dir(&music).unwrap();
            let database = dir.path().join("streamline.db");
            let connection = || streamline_db::open(&database).unwrap();
            let writer = Arc::new(Writer::spawn(connection()));
            let decks = Rig::that_keeps_loading(&database, Arc::clone(&writer));
            decks.save(&[("deck-a", "A")]).unwrap();
            let pool = BackgroundPool::new();
            let read_gate = Arc::new(ReadGate::new());
            let library = Arc::new(Library::new(
                connection(),
                Arc::clone(&writer),
                Arc::clone(&decks.store),
                pool.clone(),
                Arc::clone(&read_gate),
            ));

            let librarian = interfaces::library()
                .commands()
                .chain(["titles", "follow", "shown", "events", "watch", "watched"])
                .chain(["followWithTheSdk", "folderCount"])
                .fold(InterfaceSchema::new(), InterfaceSchema::command);
            let all = interfaces::all()
                .into_iter()
                .chain([(LIBRARIAN.parse().unwrap(), librarian)]);
            let modules = Arc::new(Modules::new(Arc::clone(&decks.store), all));
            let shop = Self {
                runtime: tokio::runtime::Builder::new_current_thread()
                    .enable_time()
                    .build()
                    .unwrap(),
                modules,
                module_runtime: ModuleRuntime::start(
                    Limits::default(),
                    test_hooks::compile_program(),
                    None,
                ),
                library,
                writer,
                read_gate,
                desk: None,
                decks,
                music,
                pool,
                dir,
            };
            shop.start_plugin("com.example.librarian", PLUGIN);
            shop.start_plugin("org.other.librarian", OTHER_PLUGIN);
            shop
        }

        fn provide(&mut self) {
            let desk = provide(
                &self.modules,
                Arc::clone(&self.library),
                Some(Arc::clone(&self.decks.decks)),
                self.connect(),
            );
            self.desk = Some(desk.unwrap());
        }

        fn desk(&self) -> &Arc<Desk> {
            self.desk.as_ref().unwrap()
        }

        fn connect(&self) -> Connection {
            streamline_db::open(&self.dir.path().join("streamline.db")).unwrap()
        }

        fn shows_the_library(&self) -> bool {
            let subscription = self.decks.store.subscribe(1);
            let first = self.within_time(subscription.messages()).remove(0);
            matches!(first, StoreMessage::Snapshot { entries, .. }
                if entries.iter().any(|entry| entry.instance == LIBRARY_INSTANCE))
        }

        fn start_plugin(&self, module_id: &str, instance_id: &str) {
            self.start_librarian(module_id, instance_id, "control")
                .unwrap();
        }

        /// A plugin with logic that has every command of the library in it.
        fn start_librarian(
            &self,
            module_id: &str,
            instance_id: &str,
            access: &str,
        ) -> Result<(), LoadError> {
            let requires = format!(
                "implements = [\"{LIBRARIAN}\"]
                [[requires]]
                interface = \"streamline:library@1\"
                access = \"{access}\""
            );
            self.try_to_start(module_id, instance_id, LIBRARIAN_WASM, &requires)
        }

        /// `requires` is what the manifest says of interfaces.
        fn try_to_start(
            &self,
            module_id: &str,
            instance_id: &str,
            wasm: &'static [u8],
            requires: &str,
        ) -> Result<(), LoadError> {
            let manifest = Manifest::parse(&format!(
                r#"
                id = "{module_id}"
                name = "Librarian"
                version = "1.0.0"
                author = "Example"
                hostApi = "^1.0.0"
                kind = "window"
                {requires}
                [ui]
                defaultSize = {{ width = 300, height = 200 }}
                "#
            ))
            .unwrap();
            self.runtime.block_on(async {
                let runtime = &self.module_runtime;
                let module = self.modules.load(runtime, &manifest, &[], wasm, |_| Ok(()));
                let module = module.await?;
                let started = self.modules.start(runtime, instance_id, &module);
                started.await.unwrap();
                Ok(())
            })
        }

        /// Has the logic of the plugin do something.
        fn logic(&self, command: &str, payload: Value) -> Result<Value, CommandError> {
            self.logic_of(PLUGIN, command, payload)
        }

        fn logic_of(
            &self,
            plugin: &str,
            command: &str,
            payload: Value,
        ) -> Result<Value, CommandError> {
            let sent = self
                .modules
                .send(plugin, plugin, LIBRARIAN, command, &payload);
            self.within_time(sent)
        }

        /// Sends a command to the library from the window of a plugin.
        fn send(
            &self,
            plugin: &str,
            command: &str,
            payload: &Value,
        ) -> impl Future<Output = Result<Value, CommandError>> + Send + use<> {
            self.modules.send(
                plugin,
                LIBRARY_INSTANCE,
                LIBRARY_INTERFACE,
                command,
                payload,
            )
        }

        fn window(&self, command: &str, payload: Value) -> Result<Value, CommandError> {
            self.within_time(self.send(PLUGIN, command, &payload))
        }

        fn within_time<T>(&self, answer: impl Future<Output = T>) -> T {
            self.runtime
                .block_on(async { tokio::time::timeout(WAIT, answer).await })
                .expect("it hangs")
        }

        /// What the logic of the plugin sees of the library.
        fn shown(&self) -> Map<String, Value> {
            let shown = self.logic("shown", Value::Null).unwrap();
            serde_json::from_str(shown.as_str().unwrap()).unwrap()
        }

        fn wait_until_shown(
            &self,
            what: &str,
            condition: impl Fn(&Value) -> bool,
        ) -> Map<String, Value> {
            let deadline = Instant::now() + WAIT;
            loop {
                let shown = self.shown();
                // The first snapshot can still be on its way, and then every field is null.
                if condition(&Value::Object(shown.clone())) {
                    return shown;
                }
                assert!(Instant::now() < deadline, "no {what}: {shown:?}");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        /// Waits until the logic of the plugin got the event with this list. The plugin gets what the
        /// library sends in more than one go, so an older state can be there before the event is.
        fn wait_for_event_of(&self, folder_id: &str) -> String {
            let deadline = Instant::now() + WAIT;
            loop {
                let events = self.logic("events", Value::Null).unwrap();
                let events: Vec<String> = serde_json::from_value(events).unwrap();
                if let Some(event) = events.into_iter().find(|event| event.contains(folder_id)) {
                    return event;
                }
                assert!(Instant::now() < deadline, "no event of {folder_id}");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        /// The state in the store, as a Library window has it.
        fn state(&self) -> Map<String, Value> {
            let subscription = self.decks.store.subscribe(1);
            let first = self.within_time(subscription.messages()).remove(0);
            let StoreMessage::Snapshot { entries, .. } = first else {
                panic!("no snapshot, but {first:?}");
            };
            let mut entries = entries.into_iter();
            let library = entries.find(|entry| entry.instance == LIBRARY_INSTANCE);
            library.unwrap().state
        }

        fn write(&self, write: impl FnOnce(&Connection) -> Result<(), Error> + Send + 'static) {
            let written = self.writer.write(write).unwrap();
            self.within_time(written).unwrap().unwrap();
        }

        /// Puts songs in All media with these titles, whose files aren't there. Returns their ids.
        /// Their paths have no part of the temporary folder: a search looks in the path too, and in
        /// about 1 of 300,000 runs the random name of that folder has a word like `blue` in it.
        fn seed(&self, titles: impl IntoIterator<Item = String>) -> Vec<String> {
            let songs: Vec<Song> = titles
                .into_iter()
                .enumerate()
                .map(|(number, title)| {
                    let path = format!("/not-there/seeded-{number}.mp3");
                    song(&spelling(Path::new(&path)), &title)
                })
                .collect();
            let song_ids: Vec<String> = songs.iter().map(|song| song.id.clone()).collect();
            let added = song_ids.clone();
            self.write(move |conn| {
                songs
                    .iter()
                    .try_for_each(|song| songs::upsert(conn, song))?;
                folder_entries::insert(conn, ALL_MEDIA, 0, &added).map(drop)
            });
            song_ids
        }

        /// A copy of a fixture in the music folder.
        fn copy(&self, fixture: &str, name: &str) -> String {
            let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../fixtures/audio");
            let path = self.music.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::copy(fixtures.join(fixture), &path).unwrap();
            spelling(&path)
        }

        /// Has the plugin add these paths to All media, and waits until they are there.
        fn add(&self, paths: &[&str]) {
            let request = json!({"paths": paths, "folderId": ALL_MEDIA});
            let added = self
                .window("addFiles", json!({"request": request}))
                .unwrap();
            assert_eq!(added["refused"], json!([]));
            self.wait_until_added();
        }

        fn wait_until_added(&self) {
            self.wait_for_imports(<[Value]>::is_empty);
        }

        fn wait_for_imports(&self, condition: impl Fn(&[Value]) -> bool) {
            let deadline = Instant::now() + WAIT;
            while !condition(self.state()["imports"].as_array().unwrap()) {
                assert!(Instant::now() < deadline, "{:?}", self.state()["imports"]);
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        /// The id of the song at the path, as the plugin finds it.
        fn song_at(&self, path: &str) -> Option<String> {
            let songs = json!({"songs": [{"path": path}]});
            let found = self.window("findSongs", songs).unwrap();
            found[0]["id"].as_str().map(str::to_owned)
        }

        /// Has the logic of the plugin make a folder.
        fn make(&self, parent_id: Option<&str>, name: &str) -> String {
            let folder = json!({"name": name, "parentId": parent_id});
            let folder_id = self.logic("createFolder", folder).unwrap();
            folder_id.as_str().unwrap().to_owned()
        }

        /// The names in the tree that the store has, such as `["Show", ["Intro"]]`.
        fn tree(&self) -> Value {
            names_in(&self.state()["folders"])
        }

        fn entry_ids(&self, folder_id: &str) -> Vec<u64> {
            let page = self.window("readList", query(folder_id, "", 0)).unwrap();
            let entries = page["entries"].as_array().unwrap().iter();
            entries.map(|entry| entry["id"].as_u64().unwrap()).collect()
        }

        fn entry_of(&self, folder_id: &str, path: &str) -> u64 {
            let place = self.paths_in(folder_id).iter().position(|it| it == path);
            self.entry_ids(folder_id)[place.unwrap()]
        }

        /// The titles in a list as a Library window shows them.
        fn titles_in(&self, folder_id: &str) -> Vec<String> {
            self.songs_in(folder_id).iter().map(title_of).collect()
        }

        fn paths_in(&self, folder_id: &str) -> Vec<String> {
            let songs = self.songs_in(folder_id).into_iter();
            songs.map(|song| song.path).collect()
        }

        fn songs_in(&self, folder_id: &str) -> Vec<Song> {
            let query = SearchQuery {
                folder_id: folder_id.to_owned(),
                text: String::new(),
                offset: 0,
                limit: PAGE_SIZE,
            };
            let page = self.library.page(&query).unwrap();
            page.items.into_iter().map(|item| item.song).collect()
        }

        /// Holds the writer inside a write until the returned sender is dropped.
        fn stall_writer(&self) -> std_mpsc::Sender<()> {
            let (started, wait_for_start) = std_mpsc::channel();
            let (release, wait_for_release) = std_mpsc::channel::<()>();
            let write = move |_: &Connection| {
                started.send(()).unwrap();
                let _ = wait_for_release.recv();
                Ok(())
            };
            drop(self.writer.write(write).unwrap());
            wait_for_start.recv().unwrap();
            release
        }
    }

    fn song(path: &str, title: &str) -> Song {
        Song {
            id: song_id(path, 1, 1),
            path: path.to_owned(),
            file_size: 1,
            file_mtime: 1,
            title: Some(title.to_owned()),
            artist: None,
            album: None,
            duration_sec: None,
            sample_rate: None,
            channels: None,
            bitrate_kbps: None,
            codec: None,
            added_at: 1,
            last_played_at: None,
            play_count: 0,
            missing: false,
            peaks_key: None,
            analyzed_at: None,
            analysis_failed_key: None,
            artwork_key: None,
        }
    }

    fn names_in(folders: &Value) -> Value {
        let mut names = Vec::new();
        for folder in folders.as_array().unwrap() {
            names.push(folder["name"].clone());
            if folder["children"] != json!([]) {
                names.push(names_in(&folder["children"]));
            }
        }
        names.into()
    }

    fn query(folder_id: &str, text: &str, offset: usize) -> Value {
        json!({"query": {"folderId": folder_id, "text": text, "offset": offset}})
    }

    fn titles(page: &Value) -> Vec<&str> {
        page["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["song"]["title"].as_str().unwrap())
            .collect()
    }

    #[test]
    fn the_app_knows_every_command_of_the_interface() {
        for command in interfaces::library().commands() {
            let CommandError::WrongPayload { problem } =
                read(command, json!({"other": 1})).unwrap_err()
            else {
                panic!("{command} takes everything");
            };
            assert!(problem.contains("unknown field `other`"), "{problem}");
        }
    }

    /// A plugin waits for the state before it sends its first command.
    #[test]
    fn the_library_is_in_the_state_only_once_it_takes_commands() {
        let mut shop = Shop::before_the_library();
        let read = |shop: &Shop| shop.logic("readList", query(ALL_MEDIA, "", 0));
        assert_eq!(read(&shop), Err(CommandError::Unavailable));
        assert!(!shop.shows_the_library());

        shop.provide();

        assert!(shop.shows_the_library());
        assert_eq!(read(&shop), Ok(json!({"entries": [], "total": 0})));
    }

    #[test]
    fn a_plugin_reads_a_list_page_after_page_in_the_order_of_the_list() {
        let shop = Shop::new();
        let all: Vec<String> = (0..450).map(|number| format!("Song {number}")).collect();
        let song_ids = shop.seed(all.clone());
        let pop = shop.library.create_folder(None, "Pop").unwrap();
        let twice = [&song_ids[7], &song_ids[3], &song_ids[7]].map(String::clone);
        shop.library.add_entries(&pop, 0, &twice).unwrap();

        assert_eq!(
            shop.logic("titles", json!({"folderId": ALL_MEDIA})),
            Ok(json!(all))
        );
        let last = shop.window("readList", query(ALL_MEDIA, "", 400)).unwrap();
        assert_eq!(titles(&last).len(), 50);
        assert_eq!(last["total"], 450);
        let past = shop.window("readList", query(ALL_MEDIA, "", 450)).unwrap();
        assert_eq!(past, json!({"entries": [], "total": 450}));

        let folder = shop.logic("readList", query(&pop, "", 0)).unwrap();
        assert_eq!(titles(&folder), ["Song 7", "Song 3", "Song 7"]);
        let entry_ids = [0, 1, 2].map(|place| folder["entries"][place]["id"].as_u64().unwrap());
        assert_ne!(entry_ids[0], entry_ids[2]);
        // The larger number is no way around the size of a page.
        for (limit, length) in [(json!(null), 200), (json!(3), 3), (json!(5_000), 200)] {
            let page = json!({"folderId": ALL_MEDIA, "offset": 1, "limit": limit});
            let page = shop.window("readList", json!({"query": page})).unwrap();
            assert_eq!(titles(&page).len(), length);
            assert_eq!(titles(&page)[0], "Song 1");
        }
    }

    #[test]
    fn a_plugin_searches_one_list_or_the_whole_library() {
        let shop = Shop::new();
        let song_ids = shop.seed(["Blue Moon", "Moon River", "Blue Bayou"].map(str::to_owned));
        let pop = shop.library.create_folder(None, "Pop").unwrap();
        shop.library.add_entries(&pop, 0, &song_ids[1..]).unwrap();
        let found = |folder_id: &str, text: &str| {
            let page = shop.logic("readList", query(folder_id, text, 0)).unwrap();
            println!("{text:?} in {folder_id} gives {page}");
            let titles: Vec<String> = titles(&page).into_iter().map(str::to_owned).collect();
            assert_eq!(page["total"], titles.len());
            titles
        };

        assert_eq!(found(ALL_MEDIA, "moon"), ["Blue Moon", "Moon River"]);
        assert_eq!(found(ALL_MEDIA, "moon blue"), ["Blue Moon"]);
        assert_eq!(found(&pop, "moon"), ["Moon River"]);
        assert_eq!(found(&pop, "nothing").len(), 0);
        // What is past the longest text doesn't count.
        let long = format!("moon {}{}", " ".repeat(MAX_SEARCH_CHARS), "nothing");
        assert_eq!(found(&pop, &long), ["Moon River"]);
        for gone in ["no-such-folder", ""] {
            assert_eq!(
                shop.logic("readList", query(gone, "", 0)),
                Err(failed("folderGone"))
            );
        }
    }

    #[test]
    fn a_plugin_finds_songs_by_their_id_or_their_path() {
        let shop = Shop::new();
        let path = shop.copy("mp3-cbr.mp3", "a.mp3");
        shop.add(&[&path]);
        let song_id = shop.song_at(&path).unwrap();
        let removed = shop.seed(["Removed".to_owned()]);
        shop.library.remove_from_library(&removed).unwrap();
        let odd_path = path.replace("music", "music/.");
        let songs = json!({"songs": [
            {"path": odd_path},
            {"id": removed[0]},
            {"id": song_id},
            {"id": "a".repeat(10_000)},
            {"path": shop.music},
            {"path": ""},
        ]});

        let found = shop.logic("findSongs", songs.clone()).unwrap();

        let song = &found[0];
        assert_eq!(song["id"], song_id);
        assert_eq!(song["path"], path);
        assert_eq!(song["missing"], false);
        let duration = song["duration"].as_f64().unwrap();
        assert!((1.0..60.0).contains(&duration), "{duration}");
        assert!(song["title"].is_string(), "{song}");
        assert_eq!(found, json!([song, null, song, null, null, null]));
        // The window of a plugin gets the same as its logic.
        assert_eq!(shop.window("findSongs", songs), Ok(found));
    }

    #[test]
    fn a_plugin_adds_files_and_folders_and_hears_when_they_are_there() {
        let shop = Shop::new();
        shop.logic("follow", Value::Null).unwrap();
        let pop = shop.library.create_folder(None, "Pop").unwrap();
        let one = shop.copy("flac.flac", "one.flac");
        shop.copy("mp3-cbr.mp3", "album/disc 1/two.mp3");
        let album = spelling(&shop.music.join("album"));
        let nowhere = spelling(&shop.music.join("nowhere.mp3"));
        let around = shop.music.join("album/../one.flac");
        let paths = json!([one, "one.flac", nowhere, around, album, ""]);

        let request = json!({"paths": paths, "folderId": pop});
        let added = shop.logic("addFiles", json!({"request": request})).unwrap();

        assert!(added["importId"].is_u64(), "{added}");
        assert_eq!(
            added["refused"],
            json!([
                {"path": "one.flac", "reason": "relative"},
                {"path": around, "reason": "relative"},
                {"path": "", "reason": "relative"},
                {"path": nowhere, "reason": "notFound"},
            ])
        );
        shop.wait_until_shown("songs", |library| {
            library.get("imports") == Some(&json!([])) && library["revision"].as_u64() > Some(1)
        });
        assert!(shop.song_at(&one).is_some());
        assert_eq!(shop.titles_in(&pop).len(), 2);
        assert_eq!(shop.titles_in(ALL_MEDIA).len(), 2);
        let events = shop.logic("events", Value::Null).unwrap().to_string();
        assert!(events.contains("listsChanged"), "{events}");
        assert!(events.contains(&pop), "{events}");
    }

    #[test]
    fn the_sdk_has_the_types_of_what_the_library_shows_and_sends() {
        let shop = Shop::new();
        shop.logic("follow", Value::Null).unwrap();
        let pop = shop.library.create_folder(None, "Pop").unwrap();
        let loud = shop.library.create_folder(Some(&pop), "Loud").unwrap();
        let song_ids = shop.seed(["Intro".to_owned()]);
        shop.library.add_entries(&loud, 0, &song_ids).unwrap();

        let mut shown = shop.wait_until_shown("the folders", |library| {
            library["folders"][0]["children"][0].is_object()
        });
        for name in ["undoSortFolderId", "undoFolders", "undoSongs"] {
            shown.remove(name).expect("it is for the app itself");
        }
        let shown: library::State = read_with_the_sdk(Value::Object(shown));
        assert_eq!(shown.folders[0].name, "Pop");
        assert_eq!(shown.folders[0].children[0].id, loud);
        assert!(shown.revision > 0);

        let event = shop.wait_for_event_of(&loud);
        let (name, payload) = event.split_once(' ').unwrap();
        let event = state::Event {
            source: state::Source {
                instance: LIBRARY_INSTANCE.to_owned(),
                interface: LIBRARY_INTERFACE.to_owned(),
            },
            name: name.to_owned(),
            payload: payload.to_owned(),
        };
        let changed: library::ListsChanged = read_with_the_sdk(event.read().unwrap());
        assert_eq!(changed.folder_ids, Some(vec![loud]));
        let changed = library::Event::ListsChanged(changed);
        assert_eq!(library::Event::read(&event), Some(changed));
    }

    #[test]
    fn an_add_without_a_path_or_a_list_that_can_be_used_adds_nothing() {
        let shop = Shop::new();
        let one = shop.copy("flac.flac", "one.flac");
        let add = |paths: Value, folder_id: &str| {
            let request = json!({"paths": paths, "folderId": folder_id});
            shop.window("addFiles", json!({"request": request}))
        };

        assert_eq!(
            add(json!([]), ALL_MEDIA),
            Ok(json!({"importId": null, "refused": []}))
        );
        assert_eq!(
            add(json!(["one.flac"]), ALL_MEDIA),
            Ok(json!({
                "importId": null,
                "refused": [{"path": "one.flac", "reason": "relative"}],
            }))
        );
        assert_eq!(add(json!([one]), "gone"), Err(failed("folderGone")));
        assert_eq!(shop.state()["imports"], json!([]));
        assert_eq!(shop.titles_in(ALL_MEDIA).len(), 0);
    }

    #[test]
    fn a_plugin_can_have_8_adds_waiting_and_stops_them() {
        let shop = Shop::new();
        let one = shop.copy("flac.flac", "one.flac");
        let request = json!({"request": {"paths": [one], "folderId": ALL_MEDIA}});
        let add = |plugin| shop.within_time(shop.send(plugin, "addFiles", &request));
        // Until the end of the test, so that no add gets done.
        let (release, held) = std_mpsc::channel::<()>();
        let held = Arc::new(Mutex::new(held));
        for number in 0..64 {
            let held = Arc::clone(&held);
            let place = shop
                .pool
                .reserve(streamline_core::pool::Lane::Bulk)
                .unwrap();
            drop(place.submit(&format!("held {number}"), move |_| {
                let _ = held.lock().unwrap().recv();
            }));
        }

        let added: Vec<Value> = (0..MAX_ADDS).map(|_| add(PLUGIN).unwrap()).collect();

        assert_eq!(add(PLUGIN), Err(CommandError::Busy));
        assert!(add(OTHER_PLUGIN).unwrap()["importId"].is_u64());
        let first = &added[0]["importId"];
        let stop = json!({"importId": first});
        assert_eq!(shop.logic("stopAdding", stop.clone()), Ok(Value::Null));
        // It is gone already, and this one never was there.
        assert_eq!(shop.window("stopAdding", stop), Ok(Value::Null));
        let unknown = json!({"importId": u64::MAX});
        assert_eq!(shop.window("stopAdding", unknown), Ok(Value::Null));
        let state = shop.state();
        let ids: Vec<&Value> = state["imports"]
            .as_array()
            .unwrap()
            .iter()
            .map(|import| &import["id"])
            .collect();
        assert_eq!(ids.len(), MAX_ADDS, "{ids:?}");
        assert!(!ids.contains(&first), "{ids:?}");
        let imports: Vec<library::Import> = read_with_the_sdk(state["imports"].clone());
        assert!(imports.iter().all(|import| import.state == "waiting"));
        assert!(add(PLUGIN).is_ok());
        drop(release);
    }

    #[test]
    fn songs_that_a_plugin_removes_are_gone_from_every_list_once_it_gets_the_answer() {
        let shop = Shop::new();
        let song_ids = shop.seed(["b", "a", "c"].map(str::to_owned));
        let pop = shop.library.create_folder(None, "Pop").unwrap();
        shop.library.add_entries(&pop, 0, &song_ids).unwrap();
        shop.library
            .sort(&pop, SortField::Title, SortDirection::Ascending)
            .unwrap();
        let before = shop.state();
        assert_eq!(before["undoSortFolderId"], json!(pop));

        let songs = json!({"songs": [song_ids[0], "unknown", song_ids[0]]});
        assert_eq!(shop.logic("removeSongs", songs), Ok(Value::Null));

        // What tells a Library window to read its list again, and that its Undo is over.
        let after = shop.state();
        assert!(after["revision"].as_u64() > before["revision"].as_u64());
        assert_eq!(after["undoSortFolderId"], Value::Null);
        assert_eq!(shop.titles_in(&pop), ["a", "c"]);
        assert_eq!(shop.titles_in(ALL_MEDIA), ["a", "c"]);
        let same = json!({"songs": ["unknown"]});
        assert_eq!(shop.window("removeSongs", same), Ok(Value::Null));
        assert_eq!(shop.state()["revision"], after["revision"]);
    }

    #[test]
    fn a_plugin_deletes_files_but_not_that_of_a_song_in_a_deck() {
        let shop = Shop::new();
        let [deleted, in_deck, gone, other] = ["deleted", "in-deck", "gone", "other"].map(|name| {
            let path = shop.copy("vorbis.ogg", &format!("{name}.ogg"));
            shop.add(&[&path]);
            path
        });
        let id_of = |path: &str| shop.song_at(path).unwrap();
        let deck = shop.decks.decks.deck("deck-a").unwrap();
        let load = deck.ask(false).unwrap();
        load.load_song(&id_of(&in_deck)).unwrap();
        fs::remove_file(&gone).unwrap();
        let (deleted_id, in_deck_id, gone_id) = (id_of(&deleted), id_of(&in_deck), id_of(&gone));

        let songs = json!([deleted_id, "unknown", in_deck_id, gone_id]);
        let delete = json!({"songs": songs, "permanently": true});
        let outcome = shop.logic("deleteFiles", delete).unwrap();

        assert_eq!(
            outcome,
            json!({
                "deleted": [deleted_id],
                "failed": [
                    {"song": "unknown", "reason": "unknownSong"},
                    {"song": in_deck_id, "reason": "inDeck"},
                    {"song": gone_id, "reason": "gone"},
                ],
                "removalFailed": false,
            })
        );
        assert!(!Path::new(&deleted).exists());
        assert!(Path::new(&in_deck).exists() && Path::new(&other).exists());
        assert_eq!(shop.song_at(&deleted), None);
        assert_eq!(shop.titles_in(ALL_MEDIA).len(), 3);
        // Without a choice nothing is deleted.
        let wrong = shop.window("deleteFiles", json!({"songs": [id_of(&other)]}));
        assert!(matches!(wrong, Err(CommandError::WrongPayload { .. })));
        assert!(Path::new(&other).exists());
    }

    #[test]
    fn a_command_that_is_too_large_or_for_no_library_does_nothing() {
        let shop = Shop::new();
        let kept = shop.seed(["Kept".to_owned()]).remove(0);
        let many = |count: usize| vec![kept.clone(); count];
        let too_many = |command: &str, payload: Value| {
            assert_eq!(shop.logic(command, payload), Err(failed("tooMany")));
        };

        let ids: Vec<_> = many(201).iter().map(|id| json!({"id": id})).collect();
        too_many("findSongs", json!({"songs": ids}));
        let delete = json!({"songs": many(201), "permanently": true});
        too_many("deleteFiles", delete);
        let request = json!({"paths": many(201), "folderId": ALL_MEDIA});
        too_many("addFiles", json!({"request": request}));
        too_many("removeSongs", json!({"songs": many(1_001)}));
        let request = json!({"folderId": "gone", "songs": many(1_001)});
        too_many("addEntries", json!({"request": request}));
        let entries = vec![1; 1_001];
        let request = json!({"fromFolderId": "a", "toFolderId": "b", "entries": entries});
        too_many("moveEntries", json!({"request": request}));
        let removed = json!({"folderId": ALL_MEDIA, "entries": entries});
        too_many("removeEntries", removed);
        assert_eq!(shop.titles_in(ALL_MEDIA), ["Kept"]);

        for (command, payload) in [
            ("readList", json!({})),
            (
                "readList",
                json!({"query": {"folderId": ALL_MEDIA, "offset": -1}}),
            ),
            ("findSongs", json!({"songs": [kept]})),
            ("findSongs", json!({"songs": [{"title": "Kept"}]})),
            ("removeSongs", json!({"songs": kept})),
        ] {
            let answer = shop.window(command, payload);
            assert!(
                matches!(answer, Err(CommandError::WrongPayload { .. })),
                "{answer:?}"
            );
        }
        for nowhere in ["main-library", "deck-a", ""] {
            let payload = json!({"songs": [kept]});
            let sent =
                shop.modules
                    .send(PLUGIN, nowhere, LIBRARY_INTERFACE, "removeSongs", &payload);
            assert_eq!(shop.within_time(sent), Err(CommandError::Unavailable));
        }
        assert_eq!(shop.titles_in(ALL_MEDIA), ["Kept"]);
    }

    #[test]
    fn a_plugin_makes_renames_moves_and_deletes_folders_and_sees_them_in_the_state() {
        let shop = Shop::new();
        shop.logic("follow", Value::Null).unwrap();
        let show = shop.make(None, " Show ");
        let news = shop.make(None, "News");
        let intro = shop.make(Some(&show), "Intro");
        let song_ids = shop.seed(["Song".to_owned()]);
        shop.library.add_entries(&intro, 0, &song_ids).unwrap();
        assert_eq!(shop.tree(), json!(["Show", ["Intro"], "News"]));

        let request = json!({"folderId": news, "beforeId": show});
        let moved = shop.logic("moveFolder", json!({"request": request}));
        assert_eq!(moved, Ok(Value::Null));
        assert_eq!(shop.tree(), json!(["News", "Show", ["Intro"]]));
        // The window of a plugin does the same, and can leave out what is optional.
        let request = json!({"folderId": intro, "parentId": news});
        let moved = shop.window("moveFolder", json!({"request": request}));
        assert_eq!(moved, Ok(Value::Null));
        let renamed = json!({"folderId": intro, "name": "Opening"});
        assert_eq!(shop.logic("renameFolder", renamed), Ok(Value::Null));
        // Only the capitals differ, and it is the same folder.
        let renamed = json!({"folderId": intro, "name": "OPENING"});
        assert_eq!(shop.window("renameFolder", renamed), Ok(Value::Null));
        assert_eq!(shop.tree(), json!(["News", ["OPENING"], "Show"]));
        assert_eq!(shop.titles_in(&intro), ["Song"]);
        let of_the_window = shop.window("createFolder", json!({"name": "Jingles"}));
        assert!(of_the_window.unwrap().is_string());

        let shown = shop.wait_until_shown("the folders", |library| {
            library["folders"][2]["name"] == "Jingles"
        });
        assert_eq!(shown["folders"][0]["id"], json!(news));
        assert_eq!(shown["folders"][0]["children"][0]["id"], json!(intro));

        let deleted = shop.logic("deleteFolder", json!({"folderId": news}));
        assert_eq!(deleted, Ok(Value::Null));
        assert_eq!(shop.tree(), json!(["Show", "Jingles"]));
        assert_eq!(
            shop.logic("readList", query(&intro, "", 0)),
            Err(failed("folderGone"))
        );
        assert_eq!(shop.titles_in(ALL_MEDIA), ["Song"]);
        shop.wait_until_shown("the deleted folders", |library| {
            library["folders"].as_array().map(Vec::len) == Some(2)
        });
    }

    #[test]
    fn a_change_of_a_folder_that_cannot_be_says_why_and_changes_nothing() {
        let shop = Shop::new();
        let show = shop.make(None, "Show");
        let intro = shop.make(Some(&show), "Intro");
        let other = shop.make(None, "intro");
        let gone = shop.make(None, "Gone");
        shop.logic("deleteFolder", json!({"folderId": gone}))
            .unwrap();
        let before = shop.state();
        let create = |name: &str, parent_id: Option<&str>| {
            let folder = json!({"name": name, "parentId": parent_id});
            shop.logic("createFolder", folder)
        };
        let rename = |folder_id: &str, name: &str| {
            shop.logic("renameFolder", json!({"folderId": folder_id, "name": name}))
        };
        let place = |folder_id: &str, parent_id: Option<&str>| {
            let request = json!({"folderId": folder_id, "parentId": parent_id});
            shop.logic("moveFolder", json!({"request": request}))
        };
        let delete = |folder_id: &str| shop.logic("deleteFolder", json!({"folderId": folder_id}));

        for (refused, reason) in [
            (create("SHOW", None), "nameTaken"),
            (create("All media", None), "nameTaken"),
            (rename(&other, "show"), "nameTaken"),
            (rename(&other, "all MEDIA"), "nameTaken"),
            (place(&other, Some(&show)), "nameTaken"),
            (create(" \t", None), "nameEmpty"),
            (rename(&show, ""), "nameEmpty"),
            (create("New", Some(&gone)), "folderGone"),
            (rename(&gone, "New"), "folderGone"),
            (place(&gone, None), "folderGone"),
            (place(&show, Some(&gone)), "folderGone"),
            (delete(&gone), "folderGone"),
            (delete(""), "folderGone"),
            (place(&show, Some(&show)), "intoItself"),
            (place(&show, Some(&intro)), "intoItself"),
            (create("New", Some(ALL_MEDIA)), "allMedia"),
            (rename(ALL_MEDIA, "New"), "allMedia"),
            (place(ALL_MEDIA, None), "allMedia"),
            (place(&show, Some(ALL_MEDIA)), "allMedia"),
            (delete(ALL_MEDIA), "allMedia"),
        ] {
            assert_eq!(refused, Err(failed(reason)));
        }
        assert_eq!(shop.state(), before);
    }

    #[test]
    fn a_plugin_cannot_make_a_tree_that_is_too_large() {
        let shop = Shop::new();
        let long = shop.make(None, &"\u{1F3B5}".repeat(300));
        let name = shop.state()["folders"][0]["name"].clone();
        assert_eq!(name.as_str().unwrap().chars().count(), 255);

        let mut deepest = long;
        for level in 2..=32 {
            deepest = shop.make(Some(&deepest), &level.to_string());
        }
        let deeper = json!({"name": "33", "parentId": deepest});
        assert_eq!(shop.logic("createFolder", deeper), Err(failed("tooDeep")));
        let other = shop.make(None, "Other");
        let request = json!({"folderId": other, "parentId": deepest});
        assert_eq!(
            shop.logic("moveFolder", json!({"request": request})),
            Err(failed("tooDeep"))
        );

        shop.write(|conn| {
            conn.execute(
                "WITH RECURSIVE numbers (number) AS (
                     SELECT 1 UNION ALL SELECT number + 1 FROM numbers WHERE number < 9966
                 )
                 INSERT INTO folders (id, name, name_key, created_at, position)
                 SELECT 'f' || number, 'f' || number, 'f' || number, 0, number FROM numbers",
                [],
            )?;
            Ok(())
        });
        // The 32 levels, the other one and this one make 10,000.
        shop.make(None, "Last");
        assert_eq!(
            shop.logic("createFolder", json!({"name": "Over"})),
            Err(failed("tooManyFolders"))
        );
    }

    /// The logic of a plugin has 16 MiB. It has the tree as text, as values and in the types of the SDK
    /// while it reads it.
    #[test]
    fn a_plugin_that_follows_the_largest_tree_that_plugins_can_make_goes_on() {
        let shop = Shop::new();
        // 32 levels take the most memory, because each folder has a list of its own in it.
        shop.write(|conn| {
            conn.execute(
                "WITH RECURSIVE numbers (number) AS (
                     SELECT 1 UNION ALL SELECT number + 1 FROM numbers WHERE number < 9999
                 )
                 INSERT INTO folders (id, parent_id, name, name_key, created_at, position)
                 SELECT printf('%036d', number),
                     iif(number % 32 = 1, NULL, printf('%036d', number - 1)),
                     printf('%033d', number), number, 0, number FROM numbers",
                [],
            )?;
            Ok(())
        });
        shop.logic("followWithTheSdk", Value::Null).unwrap();

        let wait_for_folders = |count: u32| {
            let deadline = Instant::now() + WAIT;
            while shop.logic("folderCount", Value::Null).unwrap() != json!(count) {
                assert!(Instant::now() < deadline, "no {count} folders");
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        let last = shop.make(None, "Last");
        wait_for_folders(10_000);
        let long = "\u{1F3B5}".repeat(255);
        let refused = (1..=20).find_map(|number| {
            let renamed = json!({"folderId": format!("{number:036}"), "name": long});
            shop.logic("renameFolder", renamed).err()
        });

        assert_eq!(refused, Some(failed("treeTooLarge")));
        let bytes = shop.state()["folders"].to_string().len();
        assert!((1_030_000..=1 << 20).contains(&bytes), "{bytes} bytes");
        shop.logic("deleteFolder", json!({"folderId": last}))
            .unwrap();
        wait_for_folders(9_999);
    }

    #[test]
    fn a_plugin_adds_moves_and_removes_entries_by_their_ids() {
        let shop = Shop::new();
        let song_ids = shop.seed(["a", "b", "c", "d"].map(str::to_owned));
        let (pop, rock) = (shop.make(None, "Pop"), shop.make(None, "Rock"));
        let add = |folder_id: &str, songs: &[&str], before: Option<&Value>| {
            let request = json!({"folderId": folder_id, "songs": songs, "beforeId": before});
            shop.logic("addEntries", json!({"request": request}))
                .unwrap()
        };
        let [a, b, c, d] = [0, 1, 2, 3].map(|place| song_ids[place].as_str());

        let first = add(&pop, &[c, a], None);
        let more = add(&pop, &[b, "unknown", c], Some(&first[1]));
        assert_eq!(shop.titles_in(&pop), ["c", "b", "c", "a"]);
        assert_eq!(more[1], Value::Null);
        assert_eq!(
            json!(shop.entry_ids(&pop)),
            json!([first[0], more[0], more[2], first[1]])
        );

        // Within the list they keep their ids. One that was never there is nothing.
        let request = json!({
            "fromFolderId": pop, "toFolderId": pop,
            "entries": [first[1], u64::MAX, more[0], first[1]], "beforeId": first[0],
        });
        let moved = shop.logic("moveEntries", json!({"request": request}));
        assert_eq!(moved.unwrap(), json!([first[1], null, more[0], first[1]]));
        assert_eq!(shop.titles_in(&pop), ["b", "a", "c", "c"]);

        // To another list they get new ones, in the order of the request.
        let request = json!({
            "fromFolderId": pop, "toFolderId": rock, "entries": [first[0], more[0], 9_999],
        });
        let moved = shop.window("moveEntries", json!({"request": request.clone()}));
        let moved = moved.unwrap();
        assert_eq!(shop.titles_in(&rock), ["b", "c"]);
        assert_eq!(shop.titles_in(&pop), ["a", "c"]);
        let in_rock = shop.entry_ids(&rock);
        assert_eq!(moved, json!([in_rock[1], in_rock[0], null]));
        assert!(!in_rock.contains(&first[0].as_u64().unwrap()));
        // Their old ids are of nothing now.
        let again = shop.window("moveEntries", json!({"request": request}));
        assert_eq!(again, Ok(json!([null, null, null])));

        // Out of the whole library a move adds.
        let all = shop.entry_ids(ALL_MEDIA);
        let request = json!({
            "fromFolderId": ALL_MEDIA, "toFolderId": rock, "entries": [all[3]],
            "beforeId": in_rock[0],
        });
        shop.logic("moveEntries", json!({"request": request}))
            .unwrap();
        assert_eq!(shop.titles_in(&rock), ["d", "b", "c"]);
        assert_eq!(shop.entry_ids(ALL_MEDIA), all);

        // The other list still has the song, and so has the library.
        let gone = json!({"folderId": rock, "entries": [in_rock[1], first[1], u64::MAX]});
        assert_eq!(shop.logic("removeEntries", gone), Ok(Value::Null));
        assert_eq!(shop.titles_in(&rock), ["d", "b"]);
        assert_eq!(shop.titles_in(&pop), ["a", "c"]);
        // Out of the whole library it leaves every list.
        let gone = json!({"folderId": ALL_MEDIA, "entries": [all[3]]});
        assert_eq!(shop.window("removeEntries", gone), Ok(Value::Null));
        assert_eq!(shop.titles_in(&rock), ["b"]);
        assert_eq!(shop.titles_in(ALL_MEDIA), ["a", "b", "c"]);
        assert_eq!(add(&rock, &[d], None), json!([null]));
    }

    #[test]
    fn entries_go_nowhere_without_a_list_that_takes_them() {
        let shop = Shop::new();
        let song_ids = shop.seed(["a".to_owned()]);
        let pop = shop.make(None, "Pop");
        shop.library.add_entries(&pop, 0, &song_ids).unwrap();
        let entries = shop.entry_ids(&pop);
        let before = shop.state();
        let add = |folder_id: &str| {
            let request = json!({"folderId": folder_id, "songs": song_ids});
            shop.logic("addEntries", json!({"request": request}))
        };
        let moved = |from: &str, to: &str| {
            let request = json!({"fromFolderId": from, "toFolderId": to, "entries": entries});
            shop.logic("moveEntries", json!({"request": request}))
        };

        for (refused, reason) in [
            (add("gone"), "folderGone"),
            (moved("gone", &pop), "folderGone"),
            (moved(&pop, "gone"), "folderGone"),
            (add(ALL_MEDIA), "allMedia"),
            (moved(&pop, ALL_MEDIA), "allMedia"),
        ] {
            assert_eq!(refused, Err(failed(reason)));
        }
        let gone = json!({"folderId": "gone", "entries": entries});
        assert_eq!(shop.logic("removeEntries", gone), Ok(Value::Null));
        assert_eq!(shop.state(), before);
        assert_eq!(shop.entry_ids(&pop), entries);
    }

    #[test]
    fn a_plugin_that_follows_a_folder_reads_it_again_after_each_change() {
        let shop = Shop::new();
        let titles: Vec<String> = (0..250).map(|number| format!("Song {number}")).collect();
        let song_ids = shop.seed(titles.clone());
        let pop = shop.make(None, "Pop");
        shop.logic("watch", json!({"folderId": pop})).unwrap();
        let wait_for = |expected: Result<Value, CommandError>| {
            let deadline = Instant::now() + WAIT;
            loop {
                let watched = shop.logic("watched", Value::Null);
                if watched == expected {
                    return;
                }
                assert!(Instant::now() < deadline, "{watched:?}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        wait_for(Ok(json!([])));
        let revision = |shop: &Shop| shop.state()["revision"].as_u64().unwrap();
        let before = revision(&shop);

        // By another plugin, more than a page of them.
        let request = json!({"folderId": pop, "songs": song_ids});
        let added = shop.send(OTHER_PLUGIN, "addEntries", &json!({"request": request}));
        shop.within_time(added).unwrap();
        assert_eq!(revision(&shop), before + 1);
        wait_for(Ok(json!(titles)));

        // By the user.
        let first = shop.entry_ids(&pop)[0] as i64;
        shop.library.remove_entries(&pop, &[first]).unwrap();
        wait_for(Ok(json!(titles[1..])));

        shop.library.delete_folder(&pop).unwrap();
        wait_for(Err(failed("folderGone")));
    }

    /// The one Undo of the Library window is for what the user did.
    #[test]
    fn a_plugin_leaves_the_undo_of_the_user_and_has_none_itself() {
        let shop = Shop::new();
        let (show, intro) = (shop.make(None, "Show"), shop.make(None, "Intro"));
        let place = |folder_id: &str, parent_id: Option<&str>| {
            let request = json!({"folderId": folder_id, "parentId": parent_id});
            shop.logic("moveFolder", json!({"request": request}))
                .unwrap();
        };
        let undo = || shop.state()["undoFolders"].clone();

        place(&intro, Some(&show));
        assert_eq!(undo(), Value::Null);

        shop.library
            .move_folder(&intro, None, None, streamline_library::OnNameClash::Refuse)
            .unwrap();
        shop.make(None, "New");
        assert_eq!(undo(), json!("move"));
        place(&intro, Some(&show));
        assert_eq!(undo(), Value::Null);
    }

    /// Each command that moves or takes songs, first with another song and then with one that the undo
    /// is for.
    #[test]
    fn a_plugin_leaves_the_undo_of_songs_until_it_moves_or_takes_one_of_them() {
        type Command = fn(&Shop, &str, &str) -> (&'static str, Value);
        let commands: [Command; 6] = [
            |shop, pop, path| {
                let entries = [shop.entry_of(pop, path)];
                let request = json!({"fromFolderId": pop, "toFolderId": pop, "entries": entries});
                ("moveEntries", json!({"request": request}))
            },
            |shop, pop, path| {
                let entries = [shop.entry_of(pop, path)];
                (
                    "removeEntries",
                    json!({"folderId": pop, "entries": entries}),
                )
            },
            |shop, _, path| {
                let entries = [shop.entry_of(ALL_MEDIA, path)];
                let gone = json!({"folderId": ALL_MEDIA, "entries": entries});
                ("removeEntries", gone)
            },
            |shop, _, path| {
                let songs = [shop.song_at(path)];
                ("removeSongs", json!({"songs": songs}))
            },
            |shop, _, path| {
                let songs = [shop.song_at(path)];
                ("deleteFiles", json!({"songs": songs, "permanently": true}))
            },
            |shop, pop, path| {
                let is_other = path.ends_with("other.ogg");
                let folder_id = if is_other {
                    shop.make(None, "Other")
                } else {
                    pop.to_owned()
                };
                ("deleteFolder", json!({"folderId": folder_id}))
            },
        ];
        for command in commands {
            let shop = Shop::new();
            let [other, moved, last] = ["other", "moved", "last"]
                .map(|name| shop.copy("vorbis.ogg", &format!("{name}.ogg")));
            for path in [&other, &moved, &last] {
                shop.add(&[path]);
            }
            let pop = shop.make(None, "Pop");
            let songs = [&other, &moved, &last].map(|path| shop.song_at(path).unwrap());
            let entries = shop.library.add_entries(&pop, 0, &songs).unwrap();
            shop.library
                .move_entries(&pop, &entries[1..2], &pop, 0)
                .unwrap();
            let undo = || shop.state()["undoSongs"].clone();

            for (path, expected) in [(&other, json!("order")), (&moved, Value::Null)] {
                assert_eq!(undo(), json!("order"));
                let (name, payload) = command(&shop, &pop, path);
                shop.logic(name, payload).unwrap();
                assert_eq!(undo(), expected, "{name} {path}");
            }
        }
    }

    #[test]
    fn a_plugin_that_puts_back_what_the_user_removed_leaves_nothing_to_undo() {
        type PutBack = fn(&Shop, &str, &str) -> (&'static str, Value);
        let ways: [PutBack; 2] = [
            |shop, pop, path| {
                let request = json!({"folderId": pop, "songs": [shop.song_at(path)]});
                ("addEntries", json!({"request": request}))
            },
            |shop, pop, path| {
                let entries = [shop.entry_of(ALL_MEDIA, path)];
                let request =
                    json!({"fromFolderId": ALL_MEDIA, "entries": entries, "toFolderId": pop});
                ("moveEntries", json!({"request": request}))
            },
        ];
        for put_back in ways {
            let shop = Shop::new();
            let paths = ["one", "two"].map(|name| shop.copy("vorbis.ogg", &format!("{name}.ogg")));
            for path in &paths {
                shop.add(&[path]);
            }
            let pop = shop.make(None, "Pop");
            let songs = paths.each_ref().map(|path| shop.song_at(path).unwrap());
            let entries = shop.library.add_entries(&pop, 0, &songs).unwrap();
            shop.library.remove_entries(&pop, &entries).unwrap();

            for (path, expected) in [(&paths[1], json!("remove")), (&paths[0], Value::Null)] {
                let (name, payload) = put_back(&shop, &pop, path);
                shop.logic(name, payload).unwrap();
                assert_eq!(shop.state()["undoSongs"], expected, "{name} {path}");
            }
            assert!(shop.library.undo_songs().is_err());
            assert_eq!(shop.paths_in(&pop), [paths[1].clone(), paths[0].clone()]);
        }
    }

    #[test]
    fn a_plugin_that_may_only_read_reads_searches_and_looks_up_songs() {
        let shop = Shop::new();
        let song_ids = shop.seed(["Blue Moon", "Moon River"].map(str::to_owned));
        shop.start_librarian("com.example.reader", "reader", "read")
            .unwrap();
        let ask = |command: &str, payload: Value| {
            let from_window = shop.within_time(shop.send("reader", command, &payload));
            assert_eq!(shop.logic_of("reader", command, payload), from_window);
            from_window.unwrap()
        };

        let page = json!({"folderId": ALL_MEDIA, "offset": 1, "limit": 1});
        let second = ask("readList", json!({"query": page}));
        assert_eq!(titles(&second), ["Moon River"]);
        assert_eq!(second["total"], 2);
        let search = ask("readList", query(ALL_MEDIA, "blue", 0));
        assert_eq!(titles(&search), ["Blue Moon"]);
        let songs = json!({"songs": [{"id": song_ids[1]}, {"id": "none"}]});
        let found = ask("findSongs", songs);
        assert_eq!(found[0]["title"], "Moon River");
        assert_eq!(found[1], Value::Null);
    }

    #[test]
    fn a_plugin_without_control_changes_nothing() {
        let shop = Shop::new();
        let song_ids = shop.seed(["Kept".to_owned()]);
        let pop = shop.make(None, "Pop");
        shop.library.add_entries(&pop, 0, &song_ids).unwrap();
        let entries = shop.entry_ids(&pop);
        let commands = [
            ("createFolder", json!({"name": "New"})),
            ("renameFolder", json!({"folderId": pop, "name": "New"})),
            (
                "moveFolder",
                json!({"request": {"folderId": pop, "beforeId": pop}}),
            ),
            ("deleteFolder", json!({"folderId": pop})),
            (
                "addEntries",
                json!({"request": {"folderId": pop, "songs": song_ids}}),
            ),
            (
                "moveEntries",
                json!({"request": {"fromFolderId": pop, "toFolderId": pop, "entries": entries}}),
            ),
            (
                "removeEntries",
                json!({"folderId": pop, "entries": entries}),
            ),
            ("removeSongs", json!({"songs": song_ids})),
            (
                "deleteFiles",
                json!({"songs": song_ids, "permanently": true}),
            ),
            (
                "addFiles",
                json!({"request": {"paths": [], "folderId": pop}}),
            ),
            ("stopAdding", json!({"importId": 1})),
            ("readList", query(&pop, "", 0)),
            ("findSongs", json!({"songs": [{"id": song_ids[0]}]})),
        ];
        let all: Vec<_> = commands.iter().map(|(command, _)| *command).collect();
        assert!(interfaces::library().commands().all(|it| all.contains(&it)));
        let before = shop.state();

        shop.start_librarian("com.example.reader", "reader", "read")
            .unwrap();
        shop.try_to_start("com.example.stranger", "stranger", BACKGROUND_WASM, "")
            .unwrap();
        for (command, payload) in &commands {
            let refused = shop.within_time(shop.send("stranger", command, payload));
            assert_eq!(refused, Err(CommandError::Denied), "{command}");
            if !ONLY_READS.contains(command) {
                let refused = shop.within_time(shop.send("reader", command, payload));
                assert_eq!(refused, Err(CommandError::Denied), "{command} of a window");
                let refused = shop.logic_of("reader", command, payload.clone());
                assert_eq!(refused, Err(CommandError::Denied), "{command} of logic");
            }
        }
        // Without the requirement, logic that has one of the commands in it doesn't even start.
        let refused = shop.try_to_start("com.example.sly", "sly", LIBRARIAN_WASM, "");
        let Err(LoadError::Unsatisfied(problem)) = refused else {
            panic!("it is loaded");
        };
        assert!(problem.contains("doesn't require control"), "{problem}");

        assert_eq!(shop.state(), before);
    }

    /// The code that is kept for a plugin says nothing about what it may do: that is decided again
    /// at every load, also for a plugin that was built before.
    #[test]
    fn a_plugin_from_the_cache_of_compiled_ones_may_do_what_its_manifest_says() {
        let mut shop = Shop::new();
        let song_ids = shop.seed(["Kept".to_owned()]);
        let cache = shop.dir.path().join("compiled");
        let with_cache = |program| {
            let cache = Some(Arc::new(CompileCache::new(&cache)));
            ModuleRuntime::start(Limits::default(), program, cache)
        };
        shop.module_runtime = with_cache(test_hooks::compile_program());
        shop.start_librarian("com.example.kept", "first", "control")
            .unwrap();
        // Only the cache can have the code now.
        shop.module_runtime = with_cache(CompileProgram::app_at("/no/such/program"));

        for access in ["read", "control"] {
            shop.start_librarian("com.example.kept", access, access)
                .unwrap();
            let songs = json!({"songs": [{"id": song_ids[0]}]});
            let found = shop.logic_of(access, "findSongs", songs).unwrap();
            assert_eq!(found[0]["title"], "Kept");
        }
        let folder = json!({"name": "New"});
        let refused = shop.logic_of("read", "createFolder", folder.clone());
        assert_eq!(refused, Err(CommandError::Denied));
        shop.logic_of("control", "createFolder", folder).unwrap();
    }

    /// A delete that runs, with its file gone and the song still in the library because the writer
    /// is held, one that waits behind it, and the change of the other plugin.
    struct Deletes {
        files: [String; 3],
        writer: std_mpsc::Sender<()>,
        answers: [Box<dyn Future<Output = Result<Value, CommandError>> + Unpin>; 3],
    }

    impl Deletes {
        fn start(shop: &Shop) -> Self {
            let files = ["running", "waiting", "other"]
                .map(|name| shop.copy("flac.flac", &format!("{name}.flac")));
            shop.add(&files.each_ref().map(String::as_str));
            let song_ids = files.each_ref().map(|path| shop.song_at(path).unwrap());
            let writer = shop.stall_writer();
            let delete = |plugin, song_id: &String| {
                let payload = json!({"songs": [song_id], "permanently": true});
                Box::new(Box::pin(shop.send(plugin, "deleteFiles", &payload))) as Box<_>
            };
            let answers = [
                delete(PLUGIN, &song_ids[0]),
                delete(PLUGIN, &song_ids[1]),
                delete(OTHER_PLUGIN, &song_ids[2]),
            ];
            let deadline = Instant::now() + WAIT;
            while [&files[0], &files[2]]
                .map(Path::new)
                .iter()
                .any(|file| file.exists())
            {
                assert!(Instant::now() < deadline, "the deletes don't start");
                std::thread::sleep(Duration::from_millis(1));
            }
            Self {
                files,
                writer,
                answers,
            }
        }
    }

    #[test]
    fn a_change_that_waits_is_dropped_when_its_plugin_stops() {
        let shop = Shop::new();
        let Deletes {
            files,
            writer,
            answers: [running, waiting, of_the_other],
        } = Deletes::start(&shop);

        shop.modules.stop(PLUGIN);
        drop(writer);

        assert_eq!(shop.within_time(running).unwrap()["failed"], json!([]));
        let other = shop.within_time(of_the_other).unwrap();
        assert_eq!(other["failed"], json!([]));
        assert_eq!(shop.within_time(waiting), Err(CommandError::Unavailable));
        assert!(Path::new(&files[1]).exists());
        assert_eq!(shop.paths_in(ALL_MEDIA), [files[1].clone()]);

        // It comes back under the same id, and that doesn't bring the old one back.
        shop.start_plugin("com.example.librarian", PLUGIN);
        let same = json!({"songs": ["unknown"]});
        assert_eq!(shop.window("removeSongs", same), Ok(Value::Null));
        assert!(Path::new(&files[1]).exists());
    }

    #[test]
    fn when_the_app_quits_the_change_that_runs_is_saved_and_none_begins() {
        let shop = Shop::new();
        let Deletes {
            files,
            writer,
            answers: [running, waiting, _of_the_other],
        } = Deletes::start(&shop);

        let desk = Arc::clone(shop.desk());
        let closing = std::thread::spawn(move || desk.close());
        let deadline = Instant::now() + WAIT;
        while !shop.desk().changing.is_over.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "it doesn't close");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(!closing.is_finished());
        drop(writer);
        closing.join().unwrap();

        // At once, without a wait for the answers.
        assert_eq!(shop.paths_in(ALL_MEDIA), [files[1].clone()]);
        assert!(Path::new(&files[1]).exists());
        assert!(shop.within_time(running).is_ok());
        assert_eq!(shop.within_time(waiting), Err(CommandError::Unavailable));
        let late = json!({"songs": ["unknown"]});
        assert_eq!(
            shop.window("removeSongs", late),
            Err(CommandError::Unavailable)
        );
    }

    #[test]
    fn adds_that_wait_are_dropped_when_their_plugin_stops_or_the_app_quits() {
        type End = fn(&Shop);
        let ends: [(End, &[usize]); 2] = [
            (|shop| shop.modules.stop(PLUGIN), &[0, 2]),
            (|shop| shop.desk().close(), &[0]),
        ];
        for (end, left) in ends {
            let shop = Shop::new();
            let files = ["running", "waiting", "other"]
                .map(|name| shop.copy("flac.flac", &format!("{name}.flac")));
            let busy = shop.read_gate.deck_busy();
            let add = |plugin, path: &String| {
                let request = json!({"paths": [path], "folderId": ALL_MEDIA});
                let sent = shop.send(plugin, "addFiles", &json!({"request": request}));
                shop.within_time(sent).unwrap()["importId"].clone()
            };
            let import_ids = [
                add(PLUGIN, &files[0]),
                add(PLUGIN, &files[1]),
                add(OTHER_PLUGIN, &files[2]),
            ];
            shop.wait_for_imports(|imports| imports[0]["state"] == "adding");

            end(&shop);

            let left_ids: Vec<&Value> = left.iter().map(|index| &import_ids[*index]).collect();
            shop.wait_for_imports(|imports| {
                imports
                    .iter()
                    .map(|import| &import["id"])
                    .eq(left_ids.iter().copied())
            });
            drop(busy);
            shop.wait_until_added();
            let left: Vec<String> = left.iter().map(|index| files[*index].clone()).collect();
            assert_eq!(shop.paths_in(ALL_MEDIA), left);
            // Nor does it come back at the next start.
            assert!(pending_imports::list(&shop.connect()).unwrap().is_empty());
        }
    }

    #[test]
    fn an_add_of_a_plugin_makes_way_for_the_user_and_goes_on_also_when_the_plugin_stops() {
        for stops in [false, true] {
            let shop = Shop::new();
            shop.logic("follow", Value::Null).unwrap();
            let of_the_plugin: Vec<String> = (0..2_000)
                .map(|number| {
                    let path = shop.music.join(format!("plugin/{number:04}.mp3"));
                    fs::create_dir_all(path.parent().unwrap()).unwrap();
                    fs::write(&path, b"audio").unwrap();
                    spelling(&path)
                })
                .collect();
            let of_the_user =
                ["user-1", "user-2"].map(|name| shop.copy("flac.flac", &format!("{name}.flac")));
            let folder = spelling(&shop.music.join("plugin"));
            let request = json!({"paths": [folder], "folderId": ALL_MEDIA});
            let added = shop.logic("addFiles", json!({"request": request})).unwrap();
            shop.wait_for_imports(|imports| {
                imports[0]["total"] == 2_000 && imports[0]["done"].as_u64() > Some(0)
            });
            let busy = shop.read_gate.deck_busy();

            let import_ids = of_the_user.each_ref().map(|path| {
                let request = ImportRequest {
                    by_module: false,
                    target_folder_id: ALL_MEDIA.to_owned(),
                    before_entry_id: None,
                    keep_subfolders: false,
                    as_folders: false,
                    folder_line: None,
                    paths: vec![PickedPath {
                        path: path.clone(),
                        choice: None,
                    }],
                };
                shop.library.import(request).unwrap()
            });

            let shown = shop.wait_until_shown("adds of the user", |library| {
                library["imports"].as_array().unwrap().len() == 3
            });
            let imports = shown["imports"].as_array().unwrap();
            assert_eq!(imports[0]["id"], import_ids[0]);
            assert_eq!(imports[1]["id"], import_ids[1]);
            assert_eq!(imports[2]["id"], added["importId"]);
            assert!(imports[2]["done"].as_u64() < Some(2_000), "{imports:?}");
            if stops {
                shop.modules.stop(PLUGIN);
            }
            drop(busy);
            shop.wait_until_added();

            let connection = shop.connect();
            let mut paths: Vec<String> = folder_entries::list(&connection, ALL_MEDIA, 0, 3_000)
                .unwrap()
                .into_iter()
                .map(|entry| {
                    songs::get(&connection, &entry.song_id)
                        .unwrap()
                        .unwrap()
                        .path
                })
                .collect();
            let user_at = |path: &String| paths.iter().position(|it| it == path).unwrap();
            assert!(user_at(&of_the_user[0]) < user_at(&of_the_user[1]));
            paths.retain(|path| !of_the_user.contains(path));
            assert_eq!(paths, of_the_plugin);
        }
    }

    #[test]
    fn a_path_that_is_gone_just_after_the_check_leaves_the_others_in() {
        let shop = Shop::new();
        let there = ["one", "two"].map(|name| shop.copy("flac.flac", &format!("{name}.flac")));
        let gone = ["a", "z"].map(|name| spelling(&shop.music.join(format!("{name}.flac"))));
        let paths = [&gone[0], &there[0], &gone[1], &there[1]].map(String::clone);
        let mut refused = Vec::new();

        let import_id = import(&shop.library, ALL_MEDIA, paths.to_vec(), &mut refused).unwrap();

        assert!(import_id.is_some());
        let of = |path| json!({"path": path, "reason": "notFound"});
        assert_eq!(refused, gone.each_ref().map(of));
        shop.wait_until_added();
        assert!(there.iter().all(|path| shop.song_at(path).is_some()));

        let nothing = import(&shop.library, ALL_MEDIA, gone.to_vec(), &mut Vec::new());
        assert_eq!(nothing, Ok(None));
        assert_eq!(shop.state()["imports"], json!([]));
    }

    /// A tag can hold any text, and a module can get 1 MiB in one call.
    #[test]
    fn a_page_with_long_texts_can_be_read_in_smaller_parts() {
        let shop = Shop::new();
        shop.seed(iter::repeat_n("\u{1F3B5}".repeat(MAX_TAG_CHARS + 1), 200));
        shop.write(|conn| {
            conn.execute("UPDATE songs SET artist = title, album = title", [])?;
            Ok(())
        });
        let page = |limit: u32| {
            let query = json!({"folderId": ALL_MEDIA, "offset": 0, "limit": limit});
            shop.logic("readList", json!({"query": query}))
        };

        assert_eq!(page(200), Err(CommandError::TooLarge));
        let smaller = page(50).unwrap();
        assert_eq!(titles(&smaller).len(), 50);
        let song = &smaller["entries"][0]["song"];
        for tag in ["title", "artist", "album"] {
            let length = song[tag].as_str().unwrap().chars().count();
            assert_eq!(length, MAX_TAG_CHARS, "{tag}");
        }
    }

    #[test]
    fn a_plugin_that_floods_with_reads_holds_up_nobody_but_itself() {
        let shop = Shop::new();
        shop.seed(["Song".to_owned()]);
        let payload = query(ALL_MEDIA, "", 0);
        let done: Arc<Mutex<Vec<&str>>> = Arc::default();
        let read = |plugin: &'static str| {
            let (answer, done) = (shop.send(plugin, "readList", &payload), Arc::clone(&done));
            shop.runtime.spawn(async move {
                let answer = answer.await;
                if answer.is_ok() {
                    done.lock().unwrap().push(plugin);
                }
                answer
            })
        };
        let slow_read = shop.runtime.block_on(shop.desk().reader.lock());

        // One of them can be on its way already, so at least one doesn't fit. It is the only one
        // that gets an answer now.
        let mut flood: Vec<_> = (0..MAX_WAITING + 2).map(|_| read(PLUGIN)).collect();
        let refused = shop.within_time(async {
            loop {
                if let Some(place) = flood.iter().position(|read| read.is_finished()) {
                    return flood.remove(place).await;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        });
        assert_eq!(refused.unwrap(), Err(CommandError::Busy));
        // Neither the user nor its own changes wait for the reads.
        assert_eq!(shop.titles_in(ALL_MEDIA), ["Song"]);
        let same = json!({"songs": ["unknown"]});
        assert_eq!(shop.window("removeSongs", same), Ok(Value::Null));
        let of_the_other = read(OTHER_PLUGIN);
        // Both plugins have a task with the connection, and one more each while it waits in line. The
        // other one is of the desk.
        let deadline = Instant::now() + WAIT;
        while Arc::strong_count(&shop.desk().reader) < 5 {
            assert!(Instant::now() < deadline, "they aren't in line");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(done.lock().unwrap().is_empty());
        drop(slow_read);

        assert!(shop.within_time(of_the_other).unwrap().is_ok());
        let place = done
            .lock()
            .unwrap()
            .iter()
            .position(|it| *it == OTHER_PLUGIN);
        assert!(place.unwrap() <= 1, "{place:?}");
        for read in flood {
            let _ = shop.within_time(read).unwrap();
        }
        assert!(shop.window("readList", payload.clone()).is_ok());
    }

    #[test]
    fn a_plugin_that_floods_with_changes_gets_busy_and_the_rest_is_done_in_order() {
        let shop = Shop::new();
        let song_ids = shop.seed((0..40).map(|number| number.to_string()));
        let revisions = |shop: &Shop| shop.state()["revision"].as_u64().unwrap();
        let before = revisions(&shop);
        let writer = shop.stall_writer();
        let remove = |plugin, song_id: &String| {
            shop.send(plugin, "removeSongs", &json!({"songs": [song_id]}))
        };

        let done: Arc<Mutex<Vec<usize>>> = Arc::default();
        let flood: Vec<_> = (0..30)
            .map(|number| {
                let (answer, done) = (remove(PLUGIN, &song_ids[number]), Arc::clone(&done));
                shop.runtime.spawn(async move {
                    let answer = answer.await;
                    if answer.is_ok() {
                        done.lock().unwrap().push(number);
                    }
                    answer
                })
            })
            .collect();
        let of_the_other = remove(OTHER_PLUGIN, &song_ids[35]);
        // A read doesn't wait for them.
        let page = shop.window("readList", query(ALL_MEDIA, "", 0)).unwrap();
        assert_eq!(page["total"], 40);
        drop(writer);

        assert_eq!(shop.within_time(of_the_other), Ok(Value::Null));
        for answer in flood {
            let answer = shop.within_time(answer).unwrap();
            assert!(
                matches!(answer, Ok(Value::Null) | Err(CommandError::Busy)),
                "{answer:?}"
            );
        }
        let done = done.lock().unwrap().clone();
        assert!(done.is_sorted(), "{done:?}");
        // The first can leave the queue at any moment of the flood, which makes room for one more.
        let count = done.len();
        assert!((MAX_WAITING..=MAX_WAITING + 1).contains(&count), "{count}");
        assert_eq!(shop.titles_in(ALL_MEDIA).len(), 40 - count - 1);
        assert_eq!(revisions(&shop), before + count as u64 + 1);
        assert_eq!(
            shop.within_time(remove(PLUGIN, &song_ids[39])),
            Ok(Value::Null)
        );
    }

    #[test]
    fn a_change_is_busy_while_the_database_has_no_room() {
        let shop = Shop::new();
        let song_ids = shop.seed(["Kept".to_owned()]);
        let stalled = shop.stall_writer();
        while shop.writer.write(|_| Ok(())).is_ok() {}

        let songs = json!({"songs": song_ids});
        assert_eq!(
            shop.window("removeSongs", songs.clone()),
            Err(CommandError::Busy)
        );
        drop(stalled);

        assert_eq!(shop.titles_in(ALL_MEDIA), ["Kept"]);
        let deadline = Instant::now() + WAIT;
        while shop.window("removeSongs", songs.clone()) != Ok(Value::Null) {
            assert!(Instant::now() < deadline, "it stays busy");
        }
        assert_eq!(shop.titles_in(ALL_MEDIA).len(), 0);
    }

    #[test]
    fn after_a_change_comes_a_pause_of_the_same_length() {
        let (changes, waiting) = mpsc::channel::<Change>(2);
        let (sender, times) = std_mpsc::channel();
        let took = Duration::from_millis(40);
        for _ in 0..2 {
            let sender = sender.clone();
            let change = move || {
                let started = Instant::now();
                std::thread::sleep(took);
                sender.send((started, Instant::now())).unwrap();
            };
            changes.try_send(Box::new(change)).unwrap();
        }
        drop(changes);

        tauri::async_runtime::block_on(do_changes(waiting));

        let (_, first_ended) = times.recv().unwrap();
        let (second_started, _) = times.recv().unwrap();
        assert!(second_started - first_ended >= took);
    }

    #[test]
    fn work_that_panics_answers_and_the_next_goes_on() {
        let shop = Shop::new();
        let senders: Arc<Mutex<Vec<Sender>>> = Arc::default();
        shop.modules.do_commands_of(LIBRARY_INTERFACE, {
            let senders = Arc::clone(&senders);
            move |command| {
                senders.lock().unwrap().push(command.sender);
                Box::pin(async { Ok(Value::Null) })
            }
        });
        shop.window("findSongs", Value::Null).unwrap();
        let sender = senders.lock().unwrap().remove(0);
        let (changes, waiting) = mpsc::channel(2);
        let queues = Queues {
            reads: mpsc::channel(1).0,
            changes,
            adds: Arc::default(),
            changing: Arc::default(),
        };
        tauri::async_runtime::spawn(do_changes(waiting));

        let broken = queues
            .change(sender.clone(), || panic!("on purpose"))
            .unwrap();
        let next = queues.change(sender, || Ok(json!(1))).unwrap();

        assert_eq!(
            tauri::async_runtime::block_on(broken),
            Err(failed("internal"))
        );
        assert_eq!(tauri::async_runtime::block_on(next), Ok(json!(1)));
    }
}
