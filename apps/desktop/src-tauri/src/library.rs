//! The library (LIB-05, LIB-13): the commands of the Library window. They page through All media
//! with search, add the files and folders the user picked or dropped, at the bottom or at a spot,
//! stop an add, and order the list: move entries to a line, sort all with its undo, and remove
//! entries from the library. An add only takes the paths of the last pick or the last drop, so the webview
//! can't have the library open a path the user didn't hand it. The folders and the progress of the adds reach the webview through the store, as
//! `streamline:library@1`. Nothing here changes a music file.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;
use streamline_db::folders::ALL_MEDIA;
use streamline_library::{
    ImportError, ImportRequest, Item, Library, PAGE_SIZE, PickedPath, SearchQuery, SortDirection,
    SortField,
};
use tauri::State;

use crate::deck::file_name;
use crate::file_drop::DroppedFiles;
use crate::system::{PickedPaths, is_network_path};

/// Search text is cut to this many characters: more than fits in a search box, and about what
/// [`Library::page`] looks at.
const MAX_SEARCH_CHARS: usize = 2_000;

/// A row id of the library: an entry of a list, or an add. Ids count up from 1, far below what a
/// JavaScript number holds exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(transparent)]
pub struct LibraryId(#[specta(type = specta_typescript::Number)] i64);

#[derive(Debug, PartialEq, Serialize, Type)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LibraryError {
    /// Nothing was added, because these paths can't be: each says why.
    PathsRefused {
        paths: Vec<RefusedPath>,
    },
    /// The database or the background work has no room right now. Nothing changed: try again.
    Busy,
    /// The list is not as long as the webview thought, because it changed meanwhile. Nothing
    /// changed.
    ListChanged,
    /// The list was not the last one sorted, or it changed since.
    NothingToUndo,
    Db {
        message: String,
    },
    /// The work stopped on a bug.
    Failed {
        message: String,
    },
}

/// What an add did: it added every path but these.
#[derive(Debug, PartialEq, Serialize, Type)]
pub struct AddOutcome {
    /// The paths that can't be added, each with why. Empty when the whole add went in.
    skipped: Vec<RefusedPath>,
}

#[derive(Debug, PartialEq, Serialize, Type)]
pub struct RefusedPath {
    path: String,
    reason: PathProblem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum PathProblem {
    /// Not one of the paths of the last pick or the last drop. It says nothing of whether the path
    /// is there: the disk isn't asked.
    NotHandedOver,
    /// On a Windows network share, and not through a drive letter.
    NetworkPath,
    NotFound,
    /// The system doesn't let the app open it, or it is neither a file nor a folder.
    Unreadable,
}

/// What "Sort all" sorts by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum LibrarySortField {
    Title,
    Artist,
    Album,
    Length,
    FileName,
    DateAddedToList,
    DateAddedToLibrary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum LibrarySortDirection {
    Ascending,
    Descending,
}

#[derive(Debug, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LibraryItem {
    entry_id: LibraryId,
    song_id: String,
    title: String,
    artist: Option<String>,
    album: Option<String>,
    duration_sec: Option<f64>,
    path: String,
    /// The last check of the file could not open it.
    missing: bool,
}

#[derive(Debug, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LibraryPage {
    items: Vec<LibraryItem>,
    /// How many items match, over all pages.
    total: u32,
}

/// A page of All media, `PAGE_SIZE` items from `offset` on. With search text, the items that
/// have every word of it in their title, artist, album or path, in the order of the list.
#[tauri::command]
pub async fn library_page(
    library: State<'_, Arc<Library>>,
    text: String,
    offset: u32,
) -> Result<LibraryPage, LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || {
        let page = library
            .page(&SearchQuery {
                folder_id: ALL_MEDIA.to_owned(),
                text: text.chars().take(MAX_SEARCH_CHARS).collect(),
                offset,
                limit: PAGE_SIZE,
            })
            .map_err(db_error)?;
        Ok(LibraryPage {
            items: page.items.into_iter().map(LibraryItem::from).collect(),
            total: page.total,
        })
    })
    .await
}

/// Adds the songs of the files and folders to All media, in path order: at the line above the
/// entry `before_entry_id`, or at the bottom without it. The add runs on the background pool, and
/// its progress is in the store. A path that can't be read is left out and named in the answer,
/// and the rest is added. A path that the last pick and the last drop don't hold refuses the whole
/// add, and so does an add where no path can be added.
#[tauri::command]
pub async fn library_add(
    library: State<'_, Arc<Library>>,
    picked_paths: State<'_, Arc<PickedPaths>>,
    dropped_files: State<'_, Arc<DroppedFiles>>,
    paths: Vec<PathBuf>,
    before_entry_id: Option<LibraryId>,
) -> Result<AddOutcome, LibraryError> {
    let not_handed_over = refused_with(&paths, |path| {
        (!picked_paths.contains(path) && !dropped_files.contains(path))
            .then_some(PathProblem::NotHandedOver)
    });
    if !not_handed_over.is_empty() {
        return Err(LibraryError::PathsRefused {
            paths: not_handed_over,
        });
    }
    let library = Arc::clone(&library);
    blocking(move || {
        let (paths, skipped) = checked_paths(paths);
        if paths.is_empty() && !skipped.is_empty() {
            return Err(LibraryError::PathsRefused { paths: skipped });
        }
        library
            .import(ImportRequest {
                target_folder_id: ALL_MEDIA.to_owned(),
                before_entry_id: before_entry_id.map(|entry_id| entry_id.0),
                keep_subfolders: false,
                paths: paths
                    .into_iter()
                    .map(|path| PickedPath { path, choice: None })
                    .collect(),
            })
            .map_err(import_error)?;
        Ok(AddOutcome { skipped })
    })
    .await
}

/// "Stop": ends the add, also one that waits for its disk. What it already added stays.
#[tauri::command]
pub async fn library_stop_import(
    library: State<'_, Arc<Library>>,
    import_id: LibraryId,
) -> Result<(), LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || library.stop_import(import_id.0).map_err(db_error)).await
}

/// The ids of the entries at the positions `offset` to `offset + count` of the items that match
/// the text, in the order of the list. This is how the webview selects a whole range, or all of
/// the list, without having every page.
#[tauri::command]
pub async fn library_entry_ids(
    library: State<'_, Arc<Library>>,
    text: String,
    offset: u32,
    count: u32,
) -> Result<Vec<LibraryId>, LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || {
        library
            .entry_ids(
                ALL_MEDIA,
                &text.chars().take(MAX_SEARCH_CHARS).collect::<String>(),
                offset,
                count,
            )
            .map(|entry_ids| entry_ids.into_iter().map(LibraryId).collect())
            .map_err(db_error)
    })
    .await
}

/// Moves the entries to the line of All media: 0 is above the first item and the number of items
/// is below the last, as the list was when the webview drew it. The entries keep their order
/// among themselves. An id that is not an entry any more is skipped.
#[tauri::command]
pub async fn library_move(
    library: State<'_, Arc<Library>>,
    entry_ids: Vec<LibraryId>,
    line: u32,
) -> Result<(), LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || {
        let entry_ids: Vec<i64> = entry_ids.into_iter().map(|entry_id| entry_id.0).collect();
        library
            .move_entries(ALL_MEDIA, &entry_ids, ALL_MEDIA, i64::from(line))
            .map(drop)
            .map_err(db_error)
    })
    .await
}

/// "Sort all": sorts the whole list at once, which keeps its old order for [`library_undo_sort`].
#[tauri::command]
pub async fn library_sort(
    library: State<'_, Arc<Library>>,
    field: LibrarySortField,
    direction: LibrarySortDirection,
) -> Result<(), LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || {
        library
            .sort(ALL_MEDIA, field.into(), direction.into())
            .map_err(db_error)
    })
    .await
}

/// "Undo": puts the list back in the order it had before the last sort, if it did not change
/// since.
#[tauri::command]
pub async fn library_undo_sort(library: State<'_, Arc<Library>>) -> Result<(), LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || library.undo_sort(ALL_MEDIA).map_err(db_error)).await
}

/// "Remove from the library": takes the songs of the entries out of every list. Their files stay
/// on disk, and their rows stay, so they come back with their play counts when added again. An
/// id that is not an entry any more is skipped.
#[tauri::command]
pub async fn library_remove(
    library: State<'_, Arc<Library>>,
    entry_ids: Vec<LibraryId>,
) -> Result<(), LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || {
        let entry_ids: Vec<i64> = entry_ids.into_iter().map(|entry_id| entry_id.0).collect();
        library
            .remove_entries(ALL_MEDIA, &entry_ids)
            .map(drop)
            .map_err(db_error)
    })
    .await
}

/// Goes on with the adds that a quit cut off. Call it once after the start, off the thread of the
/// event loop.
pub fn resume_adding(library: &Library) {
    if let Err(err) = library.continue_imports() {
        tracing::warn!(%err, "the adds that a quit cut off did not start again");
    }
}

impl From<LibrarySortField> for SortField {
    fn from(field: LibrarySortField) -> Self {
        match field {
            LibrarySortField::Title => Self::Title,
            LibrarySortField::Artist => Self::Artist,
            LibrarySortField::Album => Self::Album,
            LibrarySortField::Length => Self::Length,
            LibrarySortField::FileName => Self::FileName,
            LibrarySortField::DateAddedToList => Self::DateAddedToList,
            LibrarySortField::DateAddedToLibrary => Self::DateAddedToLibrary,
        }
    }
}

impl From<LibrarySortDirection> for SortDirection {
    fn from(direction: LibrarySortDirection) -> Self {
        match direction {
            LibrarySortDirection::Ascending => Self::Ascending,
            LibrarySortDirection::Descending => Self::Descending,
        }
    }
}

impl From<Item> for LibraryItem {
    fn from(item: Item) -> Self {
        let song = item.song;
        Self {
            entry_id: LibraryId(item.entry_id),
            song_id: song.id,
            title: song
                .title
                .unwrap_or_else(|| file_name(Path::new(&song.path))),
            artist: song.artist,
            album: song.album,
            duration_sec: song.duration_sec,
            path: song.path,
            missing: song.missing,
        }
    }
}

/// The paths that can be added, in the one spelling the library keeps so a file can't be in there
/// twice, and each path that can't be, with why.
fn checked_paths(paths: Vec<PathBuf>) -> (Vec<String>, Vec<RefusedPath>) {
    let mut addable = Vec::new();
    let mut skipped = Vec::new();
    for path in paths {
        match problem_with(&path) {
            Some(reason) => skipped.push(RefusedPath {
                path: path.display().to_string(),
                reason,
            }),
            None => addable.push(
                path.components()
                    .collect::<PathBuf>()
                    .to_string_lossy()
                    .into_owned(),
            ),
        }
    }
    (addable, skipped)
}

fn refused_with(
    paths: &[PathBuf],
    problem_with: impl Fn(&Path) -> Option<PathProblem>,
) -> Vec<RefusedPath> {
    paths
        .iter()
        .filter_map(|path| {
            Some(RefusedPath {
                path: path.display().to_string(),
                reason: problem_with(path)?,
            })
        })
        .collect()
}

/// Why the path can't be added, if it can't. A network path is refused before the disk is
/// asked: opening one would send the user's Windows credentials to its server. Only a file or a
/// folder is opened: opening a pipe waits for a writer, and would hold up a thread for good.
fn problem_with(path: &Path) -> Option<PathProblem> {
    if is_network_path(path) {
        return Some(PathProblem::NetworkPath);
    }
    match path.metadata() {
        Ok(metadata) if metadata.is_dir() => {
            path.read_dir().is_err().then_some(PathProblem::Unreadable)
        }
        Ok(metadata) if metadata.is_file() => {
            File::open(path).is_err().then_some(PathProblem::Unreadable)
        }
        Ok(_) => Some(PathProblem::Unreadable),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Some(PathProblem::NotFound),
        Err(_) => Some(PathProblem::Unreadable),
    }
}

fn import_error(err: ImportError) -> LibraryError {
    match err {
        ImportError::Db(err) => db_error(err),
        ImportError::QueueFull(_) => LibraryError::Busy,
        ImportError::Unreadable { path, .. } => LibraryError::PathsRefused {
            paths: vec![RefusedPath {
                path,
                reason: PathProblem::Unreadable,
            }],
        },
    }
}

fn db_error(err: streamline_db::Error) -> LibraryError {
    match err {
        streamline_db::Error::WriterFull => LibraryError::Busy,
        streamline_db::Error::PositionOutOfRange { .. } => LibraryError::ListChanged,
        streamline_db::Error::NothingToUndo => LibraryError::NothingToUndo,
        err => LibraryError::Db {
            message: err.to_string(),
        },
    }
}

/// Pages, searches and adds touch the disk and wait for the writer. A panic in them answers with
/// an error: a command that panicked would never answer, and the webview would wait for it
/// forever.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, LibraryError> + Send + 'static,
) -> Result<T, LibraryError> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .unwrap_or_else(|err| {
            tracing::error!(?err, "the library work panicked");
            Err(LibraryError::Failed {
                message: "the library stopped on an unexpected error".to_owned(),
            })
        })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use streamline_core::pool::{BackgroundPool, Lane};
    use streamline_core::store::Store;
    use streamline_db::Writer;
    use streamline_db::pending_imports;
    use streamline_library::ReadGate;
    use tauri::ipc::{CallbackFn, InvokeBody};
    use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context};
    use tauri::webview::InvokeRequest;
    use tauri::{WebviewWindow, WebviewWindowBuilder};
    use tempfile::TempDir;

    use super::*;
    use crate::ipc::WEBVIEW_ORIGIN;

    struct TestApp {
        window: WebviewWindow<MockRuntime>,
        library: Arc<Library>,
        writer: Arc<Writer>,
        dropped: Arc<DroppedFiles>,
        picked: Arc<PickedPaths>,
        pool: BackgroundPool,
        dir: TempDir,
    }

    impl TestApp {
        fn new() -> Self {
            Self::open(tempfile::tempdir().unwrap())
        }

        /// The app as it starts with the database in `dir`.
        fn open(dir: TempDir) -> Self {
            let db_path = dir.path().join("streamline.db");
            let pool = BackgroundPool::new();
            let writer = Arc::new(Writer::spawn(streamline_db::open(&db_path).unwrap()));
            let library = Arc::new(
                Library::new(
                    streamline_db::open(&db_path).unwrap(),
                    Arc::clone(&writer),
                    Arc::new(Store::new(1)),
                    pool.clone(),
                    Arc::new(ReadGate::new()),
                )
                .unwrap(),
            );
            let dropped = Arc::new(DroppedFiles::new(Arc::new(Store::new(1))));
            let picked = Arc::new(PickedPaths::default());
            let app = mock_builder()
                .manage(Arc::clone(&library))
                .manage(Arc::clone(&dropped))
                .manage(Arc::clone(&picked))
                .invoke_handler(crate::ipc::builder::<MockRuntime>().invoke_handler())
                .build(mock_context(tauri::test::noop_assets()))
                .expect("mock app builds");
            let window = WebviewWindowBuilder::new(&app, "main", Default::default())
                .build()
                .expect("mock webview builds");
            Self {
                window,
                library,
                writer,
                dropped,
                picked,
                pool,
                dir,
            }
        }

        /// A folder with a song for each title, named after it.
        fn music(&self, titles: &[&str]) -> PathBuf {
            let music = self.dir.path().join("music");
            fs::create_dir_all(&music).unwrap();
            for title in titles {
                fs::write(music.join(format!("{title}.mp3")), b"not really audio").unwrap();
            }
            music
        }

        /// The reply as the webview gets it, success or error.
        fn invoke(&self, command: &str, args: Value) -> Value {
            let reply = get_ipc_response(
                &self.window,
                InvokeRequest {
                    cmd: command.into(),
                    callback: CallbackFn(0),
                    error: CallbackFn(1),
                    url: WEBVIEW_ORIGIN.parse().expect("valid url"),
                    body: InvokeBody::Json(args),
                    headers: Default::default(),
                    invoke_key: INVOKE_KEY.to_string(),
                },
            );
            match reply {
                Ok(body) => body.deserialize().expect("a JSON reply"),
                Err(err) => err,
            }
        }

        fn page(&self, text: &str, offset: u32) -> Value {
            self.invoke("library_page", json!({"text": text, "offset": offset}))
        }

        /// Adds what the user just dropped on the window.
        fn add(&self, paths: &[&Path]) -> Value {
            self.drop_files(paths);
            self.add_without_handing_over(paths)
        }

        fn drop_files(&self, paths: &[&Path]) {
            self.dropped
                .set(paths.iter().map(|path| path.to_path_buf()).collect());
        }

        fn pick(&self, paths: &[&Path]) {
            self.picked
                .set(paths.iter().map(|path| path.to_path_buf()).collect());
        }

        fn add_without_handing_over(&self, paths: &[&Path]) -> Value {
            self.invoke(
                "library_add",
                json!({"paths": paths, "beforeEntryId": null}),
            )
        }

        fn wait_for_total(&self, total: u32) -> Value {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let found = self.page("", 0);
                if found["total"] == total {
                    return found;
                }
                assert!(Instant::now() < deadline, "not {total} items: {found}");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    /// What an add says when every path was added.
    fn nothing_skipped() -> Value {
        json!({"skipped": []})
    }

    fn titles(page: &Value) -> Vec<&str> {
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["title"].as_str().unwrap())
            .collect()
    }

    #[test]
    fn the_webview_adds_a_folder_and_pages_through_its_songs() {
        let app = TestApp::new();
        let music = app.music(&["Yesterday", "Help"]);

        let added = app.add(&[&music]);
        let all = app.wait_for_total(2);

        assert_eq!(added, nothing_skipped());
        assert_eq!(titles(&all), ["Help", "Yesterday"]);
        let item = &all["items"][1];
        assert_eq!(item["path"], json!(music.join("Yesterday.mp3")));
        assert_eq!(item["songId"].as_str().unwrap().len(), 32);
        assert!(item["entryId"].is_number());
        assert_eq!(item["missing"], false);
        assert!(music.join("Yesterday.mp3").exists());
    }

    #[test]
    fn a_page_starts_at_its_offset_and_holds_no_more_than_a_page() {
        let app = TestApp::new();
        let titles: Vec<String> = (0..250).map(|number| format!("song {number:03}")).collect();
        let music = app.music(&titles.iter().map(String::as_str).collect::<Vec<_>>());
        app.add(&[&music]);
        app.wait_for_total(250);

        let first = app.page("", 0);
        let second = app.page("", PAGE_SIZE);

        assert_eq!(first["items"].as_array().unwrap().len(), PAGE_SIZE as usize);
        assert_eq!(first["total"], 250);
        assert_eq!(second["items"].as_array().unwrap().len(), 50);
        assert_eq!(second["items"][0]["title"], "song 200");
    }

    #[test]
    fn a_file_is_added_at_the_line_above_the_entry_it_names() {
        let app = TestApp::new();
        let music = app.music(&["a", "c"]);
        app.add(&[&music.join("a.mp3"), &music.join("c.mp3")]);
        let all = app.wait_for_total(2);
        let entry_of_c = all["items"][1]["entryId"].clone();
        fs::write(music.join("b.mp3"), b"not really audio").unwrap();
        app.drop_files(&[&music.join("b.mp3")]);

        let added = app.invoke(
            "library_add",
            json!({"paths": [music.join("b.mp3")], "beforeEntryId": entry_of_c}),
        );

        assert_eq!(added, nothing_skipped());
        let all = app.wait_for_total(3);
        assert_eq!(titles(&all), ["a", "b", "c"]);
    }

    #[test]
    fn search_finds_the_songs_with_every_word_and_keeps_their_order() {
        let app = TestApp::new();
        let music = app.music(&["Yesterday", "Help", "Yesterday Once More"]);
        app.add(&[&music]);
        app.wait_for_total(3);

        let found = app.page("yester more", 0);

        assert_eq!(found["total"], 1);
        assert_eq!(titles(&found), ["Yesterday Once More"]);
        assert_eq!(app.page("yester", 0)["total"], 2);
    }

    #[test]
    fn search_text_is_cut_to_the_cap() {
        let app = TestApp::new();
        let music = app.music(&["Help"]);
        app.add(&[&music]);
        app.wait_for_total(1);
        let padding = " ".repeat(MAX_SEARCH_CHARS - 4);

        assert_eq!(app.page(&format!("help{padding}"), 0)["total"], 1);
        assert_eq!(app.page(&format!("{padding}nope"), 0)["total"], 0);
        // The word past the cap doesn't count.
        assert_eq!(app.page(&format!("help{padding}nope"), 0)["total"], 1);
        assert_eq!(app.page(&"é".repeat(1_000_000), 0)["total"], 0);
    }

    #[test]
    fn the_paths_that_can_be_added_are_added_and_each_that_cant_is_named_with_its_reason() {
        let app = TestApp::new();
        let music = app.music(&["Help"]);
        let nowhere = app.dir.path().join("nowhere");
        let also_nowhere = app.dir.path().join("also nowhere");
        let yesterday = app.dir.path().join("Yesterday.mp3");
        fs::write(&yesterday, b"not really audio").unwrap();

        let added = app.add(&[&nowhere, &music, &also_nowhere, &yesterday]);

        assert_eq!(
            added,
            json!({"skipped": [
                {"path": nowhere, "reason": "notFound"},
                {"path": also_nowhere, "reason": "notFound"},
            ]})
        );
        let all = app.wait_for_total(2);
        assert_eq!(titles(&all), ["Help", "Yesterday"]);
    }

    #[test]
    fn an_add_where_no_path_can_be_added_is_refused_with_the_reason_for_each() {
        let app = TestApp::new();
        let nowhere = app.dir.path().join("nowhere");
        let also_nowhere = app.dir.path().join("also nowhere");

        let refused = app.add(&[&nowhere, &also_nowhere]);

        assert_eq!(
            refused,
            json!({"kind": "pathsRefused", "paths": [
                {"path": nowhere, "reason": "notFound"},
                {"path": also_nowhere, "reason": "notFound"},
            ]})
        );
        assert_eq!(app.page("", 0)["total"], 0);
    }

    #[test]
    fn a_path_the_user_never_handed_over_is_refused_without_saying_whether_it_is_there() {
        let app = TestApp::new();
        let music = app.music(&["Help"]);
        let song = music.join("Help.mp3");
        let nowhere = app.dir.path().join("nowhere");

        let refused = app.add_without_handing_over(&[&music, &song, &nowhere, Path::new("")]);

        assert_eq!(
            refused,
            json!({"kind": "pathsRefused", "paths": [
                {"path": music, "reason": "notHandedOver"},
                {"path": song, "reason": "notHandedOver"},
                {"path": nowhere, "reason": "notHandedOver"},
                {"path": "", "reason": "notHandedOver"},
            ]})
        );
        assert_eq!(app.page("", 0)["total"], 0);
    }

    #[test]
    fn one_path_that_was_not_handed_over_refuses_the_whole_add() {
        let app = TestApp::new();
        let music = app.music(&["Help", "Yesterday"]);
        let help = music.join("Help.mp3");
        let yesterday = music.join("Yesterday.mp3");
        app.drop_files(&[&help]);

        let refused = app.add_without_handing_over(&[&help, &yesterday]);

        assert_eq!(
            refused,
            json!({"kind": "pathsRefused", "paths": [{"path": yesterday, "reason": "notHandedOver"}]})
        );
        assert_eq!(app.page("", 0)["total"], 0);
    }

    #[test]
    fn the_paths_a_dialog_returned_are_added() {
        let app = TestApp::new();
        let music = app.music(&["Help"]);
        app.pick(&[&music]);

        let added = app.add_without_handing_over(&[&music]);

        assert_eq!(added, nothing_skipped());
        app.wait_for_total(1);
    }

    #[test]
    fn only_the_last_drop_and_the_last_pick_are_added() {
        let app = TestApp::new();
        let music = app.music(&["Help", "Yesterday", "Imagine", "Hey Jude"]);
        let songs: Vec<PathBuf> = ["Help", "Yesterday", "Imagine", "Hey Jude"]
            .iter()
            .map(|title| music.join(format!("{title}.mp3")))
            .collect();
        app.drop_files(&[&songs[0]]);
        app.drop_files(&[&songs[1]]);
        app.pick(&[&songs[2]]);
        app.pick(&[&songs[3]]);

        let refused = app.add_without_handing_over(&[&songs[0], &songs[2]]);

        assert_eq!(
            refused,
            json!({"kind": "pathsRefused", "paths": [
                {"path": songs[0], "reason": "notHandedOver"},
                {"path": songs[2], "reason": "notHandedOver"},
            ]})
        );
        assert_eq!(
            app.add_without_handing_over(&[&songs[1], &songs[3]]),
            nothing_skipped()
        );
        app.wait_for_total(2);
    }

    #[cfg(unix)]
    #[test]
    fn a_pipe_is_refused_without_being_opened() {
        let app = TestApp::new();
        let pipe = app.dir.path().join("pipe");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&pipe)
                .status()
                .unwrap()
                .success()
        );
        app.drop_files(&[&pipe]);
        let (sender, receiver) = std::sync::mpsc::channel();

        // Opening a pipe waits for a writer, so a regression would hang here.
        std::thread::spawn(move || {
            let _ = sender.send(app.add_without_handing_over(&[&pipe]));
        });

        let refused = receiver
            .recv_timeout(Duration::from_secs(10))
            .expect("the pipe was opened");
        assert_eq!(refused["paths"][0]["reason"], "unreadable");
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cant_be_read_is_refused_and_added_once_it_can() {
        use std::os::unix::fs::PermissionsExt;

        let app = TestApp::new();
        let music = app.music(&["Help"]);
        fs::set_permissions(&music, fs::Permissions::from_mode(0o000)).unwrap();

        let refused = app.add(&[&music]);

        fs::set_permissions(&music, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            refused,
            json!({"kind": "pathsRefused", "paths": [{"path": music, "reason": "unreadable"}]})
        );
        assert_eq!(app.add(&[&music]), nothing_skipped());
        app.wait_for_total(1);
    }

    #[cfg(windows)]
    #[test]
    fn a_network_share_is_refused_before_the_disk_is_asked() {
        for path in [
            r"\\host\music",
            r"\\?\UNC\host\music",
            r"\\.\pipe\music",
            r"\\?\GLOBALROOT\Device\Mup\host\music",
        ] {
            assert_eq!(
                problem_with(Path::new(path)),
                Some(PathProblem::NetworkPath),
                "{path}"
            );
        }
    }

    #[test]
    fn a_path_has_one_spelling() {
        let app = TestApp::new();
        let music = app.music(&["Help"]);

        let (spellings, skipped) = checked_paths(vec![
            music.join(""),
            music.join("."),
            music.join("Help.mp3"),
        ]);

        assert!(skipped.is_empty());
        let music = music.to_str().unwrap();
        assert_eq!(spellings[..2], [music, music]);
        assert_eq!(
            Path::new(&spellings[2]),
            Path::new(music).join("Help.mp3").as_path()
        );
    }

    #[test]
    fn an_add_that_has_no_place_in_the_background_queue_says_to_try_again() {
        let app = TestApp::new();
        let music = app.music(&["Help"]);
        let places: Vec<_> = (0..Lane::Bulk.queue_limit())
            .map(|_| app.pool.reserve(Lane::Bulk).unwrap())
            .collect();

        let refused = app.add(&[&music]);

        assert_eq!(refused, json!({"kind": "busy"}));
        drop(places);
        assert_eq!(app.add(&[&music]), nothing_skipped());
        app.wait_for_total(1);
    }

    /// The songs a.mp3, b.mp3 and so on, one for each title, added in path order.
    fn library_of(app: &TestApp, titles: &[&str]) -> Value {
        let music = app.music(titles);
        app.add(&[&music]);
        app.wait_for_total(titles.len() as u32)
    }

    fn entry_ids(page: &Value) -> Vec<Value> {
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["entryId"].clone())
            .collect()
    }

    #[test]
    fn the_webview_gets_the_entry_ids_of_a_range_of_the_list_and_of_a_search() {
        let app = TestApp::new();
        let all = library_of(&app, &["a", "b", "c", "d"]);
        let ids = entry_ids(&all);

        let middle = app.invoke(
            "library_entry_ids",
            json!({"text": "", "offset": 1, "count": 2}),
        );
        let found = app.invoke(
            "library_entry_ids",
            json!({"text": "c.mp", "offset": 0, "count": 100}),
        );
        let everything = app.invoke(
            "library_entry_ids",
            json!({"text": "", "offset": 0, "count": u32::MAX}),
        );

        assert_eq!(middle, json!(ids[1..3]));
        assert_eq!(found, json!(ids[2..3]));
        assert_eq!(everything, json!(ids));
    }

    #[test]
    fn selected_entries_move_to_a_line_and_keep_their_order_among_themselves() {
        let app = TestApp::new();
        let ids = entry_ids(&library_of(&app, &["a", "b", "c", "d"]));

        let moved = app.invoke(
            "library_move",
            json!({"entryIds": [ids[3], ids[0]], "line": 2}),
        );

        assert_eq!(moved, Value::Null);
        let page = app.page("", 0);
        assert_eq!(titles(&page), ["b", "a", "d", "c"]);
        assert_eq!(
            entry_ids(&page),
            [
                ids[1].clone(),
                ids[0].clone(),
                ids[3].clone(),
                ids[2].clone()
            ]
        );
    }

    #[test]
    fn a_move_to_a_line_the_list_no_longer_has_says_that_the_list_changed() {
        let app = TestApp::new();
        let ids = entry_ids(&library_of(&app, &["a", "b"]));

        let refused = app.invoke("library_move", json!({"entryIds": [ids[0]], "line": 3}));

        assert_eq!(refused, json!({"kind": "listChanged"}));
        assert_eq!(entry_ids(&app.page("", 0)), ids);
    }

    #[test]
    fn a_sort_orders_the_whole_list_and_undo_brings_the_old_order_back() {
        let app = TestApp::new();
        let ids = entry_ids(&library_of(&app, &["a", "b", "c"]));

        let sorted = app.invoke(
            "library_sort",
            json!({"field": "fileName", "direction": "descending"}),
        );

        assert_eq!(sorted, Value::Null);
        assert_eq!(titles(&app.page("", 0)), ["c", "b", "a"]);
        assert_eq!(app.invoke("library_undo_sort", json!({})), Value::Null);
        assert_eq!(entry_ids(&app.page("", 0)), ids);
    }

    #[test]
    fn every_sort_field_and_direction_is_one_the_webview_can_name() {
        let app = TestApp::new();
        library_of(&app, &["a", "b"]);

        for field in [
            "title",
            "artist",
            "album",
            "length",
            "fileName",
            "dateAddedToList",
            "dateAddedToLibrary",
        ] {
            for direction in ["ascending", "descending"] {
                let sorted = app.invoke(
                    "library_sort",
                    json!({"field": field, "direction": direction}),
                );
                assert_eq!(sorted, Value::Null, "{field} {direction}");
            }
        }
        let refused = app.invoke(
            "library_sort",
            json!({"field": "path", "direction": "ascending"}),
        );
        assert_ne!(refused, Value::Null);
    }

    #[test]
    fn undo_without_a_sort_or_after_another_change_says_there_is_nothing_to_undo() {
        let app = TestApp::new();
        let ids = entry_ids(&library_of(&app, &["a", "b", "c"]));
        let nothing = json!({"kind": "nothingToUndo"});

        assert_eq!(app.invoke("library_undo_sort", json!({})), nothing);
        app.invoke(
            "library_sort",
            json!({"field": "fileName", "direction": "descending"}),
        );
        app.invoke("library_move", json!({"entryIds": [ids[0]], "line": 0}));

        assert_eq!(app.invoke("library_undo_sort", json!({})), nothing);
    }

    #[test]
    fn removing_entries_takes_the_songs_out_of_the_library_and_leaves_their_files() {
        let app = TestApp::new();
        let music = app.music(&["a", "b", "c"]);
        app.add(&[&music]);
        let ids = entry_ids(&app.wait_for_total(3));

        let removed = app.invoke(
            "library_remove",
            json!({"entryIds": [ids[0], ids[2], 9_999]}),
        );

        assert_eq!(removed, Value::Null);
        assert_eq!(titles(&app.page("", 0)), ["b"]);
        assert!(music.join("a.mp3").exists() && music.join("c.mp3").exists());
        assert_eq!(app.add(&[&music]), nothing_skipped());
        assert_eq!(app.wait_for_total(3)["total"], 3);
    }

    #[test]
    fn a_full_writer_queue_says_to_try_again_for_every_change_to_the_list() {
        let app = TestApp::new();
        let ids = entry_ids(&library_of(&app, &["a", "b"]));
        app.invoke(
            "library_sort",
            json!({"field": "fileName", "direction": "descending"}),
        );
        let (stalled, full) = {
            let (started, wait_for_start) = std::sync::mpsc::channel::<()>();
            let (sender, receiver) = std::sync::mpsc::channel::<()>();
            let writer = Arc::clone(&app.writer);
            writer
                .write(move |_| {
                    started.send(()).unwrap();
                    let _ = receiver.recv();
                    Ok(())
                })
                .unwrap();
            wait_for_start.recv().unwrap();
            let queued: Vec<_> = std::iter::from_fn(|| writer.write(|_| Ok(())).ok()).collect();
            (sender, queued)
        };
        let busy = json!({"kind": "busy"});

        assert_eq!(
            app.invoke("library_move", json!({"entryIds": [ids[0]], "line": 0})),
            busy
        );
        assert_eq!(
            app.invoke(
                "library_sort",
                json!({"field": "title", "direction": "ascending"})
            ),
            busy
        );
        assert_eq!(app.invoke("library_undo_sort", json!({})), busy);
        assert_eq!(
            app.invoke("library_remove", json!({"entryIds": [ids[0]]})),
            busy
        );
        drop((stalled, full));
    }

    #[test]
    fn stopping_an_add_that_is_not_there_changes_nothing() {
        let app = TestApp::new();
        let music = app.music(&["Help"]);
        app.add(&[&music]);
        app.wait_for_total(1);

        let stopped = app.invoke("library_stop_import", json!({"importId": 999}));

        assert_eq!(stopped, Value::Null);
        assert_eq!(app.page("", 0)["total"], 1);
    }

    #[test]
    fn an_add_that_a_quit_cut_off_goes_on_when_the_app_starts_again() {
        let app = TestApp::new();
        let music = app.music(&["Help", "Yesterday"]);
        let conn = streamline_db::open(&app.dir.path().join("streamline.db")).unwrap();
        pending_imports::create(
            &conn,
            ALL_MEDIA,
            false,
            None,
            &[PickedPath {
                path: music.to_str().unwrap().to_owned(),
                choice: None,
            }],
        )
        .unwrap();
        let TestApp { dir, .. } = app;
        let restarted = TestApp::open(dir);
        assert_eq!(restarted.page("", 0)["total"], 0);

        resume_adding(&restarted.library);

        restarted.wait_for_total(2);
    }

    #[test]
    fn an_item_without_a_title_goes_by_its_file_name_and_shows_that_its_file_is_missing() {
        let song = streamline_db::songs::Song {
            id: "id".to_owned(),
            path: Path::new("music").join("a.mp3").display().to_string(),
            file_size: 1,
            file_mtime: 1,
            title: None,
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
            missing: true,
            peaks_key: None,
            analyzed_at: None,
        };

        let item = LibraryItem::from(Item {
            entry_id: 7,
            position: 0,
            song,
        });

        assert_eq!(item.title, "a.mp3");
        assert_eq!(item.entry_id, LibraryId(7));
        assert!(item.missing);
    }
}
