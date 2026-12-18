//! The library (LIB-05): the commands of the Library window. They page through All media with
//! search, add the files and folders the user picked or dropped, at the bottom or at a spot, and
//! stop an add. The folders and the progress of the adds reach the webview through the store, as
//! `streamline:library@1`. Nothing here changes a music file.

use std::fs::File;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;
use streamline_db::folders::ALL_MEDIA;
use streamline_library::{
    ImportError, ImportRequest, Item, Library, PAGE_SIZE, PickedPath, SearchQuery,
};
use tauri::State;

use crate::deck::file_name;
use crate::system::is_network_path;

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
    Db {
        message: String,
    },
    /// The work stopped on a bug.
    Failed {
        message: String,
    },
}

#[derive(Debug, PartialEq, Serialize, Type)]
pub struct RefusedPath {
    path: String,
    reason: PathProblem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum PathProblem {
    /// A relative path, or one that goes up with `..`.
    NotAbsolute,
    /// On a Windows network share, and not through a drive letter.
    NetworkPath,
    NotFound,
    /// The system doesn't let the app open it.
    Unreadable,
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
/// its progress is in the store. Refuses the whole add when one of the paths can't be added.
#[tauri::command]
pub async fn library_add(
    library: State<'_, Arc<Library>>,
    paths: Vec<PathBuf>,
    before_entry_id: Option<LibraryId>,
) -> Result<(), LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || {
        let paths = checked_paths(paths)?;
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
            .map(drop)
            .map_err(import_error)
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

/// Goes on with the adds that a quit cut off. Call it once after the start, off the thread of the
/// event loop.
pub fn resume_adding(library: &Library) {
    if let Err(err) = library.continue_imports() {
        tracing::warn!(%err, "the adds that a quit cut off did not start again");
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

/// The paths in the one spelling the library keeps, so a file can't be in there twice. Fails with
/// every path that can't be added.
fn checked_paths(paths: Vec<PathBuf>) -> Result<Vec<String>, LibraryError> {
    let refused: Vec<RefusedPath> = paths
        .iter()
        .filter_map(|path| {
            Some(RefusedPath {
                path: path.display().to_string(),
                reason: problem_with(path)?,
            })
        })
        .collect();
    if !refused.is_empty() {
        return Err(LibraryError::PathsRefused { paths: refused });
    }
    Ok(paths
        .iter()
        .map(|path| {
            path.components()
                .collect::<PathBuf>()
                .to_string_lossy()
                .into_owned()
        })
        .collect())
}

/// Why the path can't be added, if it can't. A network path is refused before the disk is
/// asked: opening one would send the user's Windows credentials to its server.
fn problem_with(path: &Path) -> Option<PathProblem> {
    if is_network_path(path) {
        return Some(PathProblem::NetworkPath);
    }
    let goes_up = path
        .components()
        .any(|component| component == Component::ParentDir);
    if !path.is_absolute() || goes_up {
        return Some(PathProblem::NotAbsolute);
    }
    match path.metadata() {
        Ok(metadata) => {
            let can_open = if metadata.is_dir() {
                path.read_dir().is_ok()
            } else {
                File::open(path).is_ok()
            };
            (!can_open).then_some(PathProblem::Unreadable)
        }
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
            let library = Arc::new(
                Library::new(
                    streamline_db::open(&db_path).unwrap(),
                    Arc::new(Writer::spawn(streamline_db::open(&db_path).unwrap())),
                    Arc::new(Store::new(1)),
                    pool.clone(),
                    Arc::new(ReadGate::new()),
                )
                .unwrap(),
            );
            let app = mock_builder()
                .manage(Arc::clone(&library))
                .invoke_handler(crate::ipc::builder::<MockRuntime>().invoke_handler())
                .build(mock_context(tauri::test::noop_assets()))
                .expect("mock app builds");
            let window = WebviewWindowBuilder::new(&app, "main", Default::default())
                .build()
                .expect("mock webview builds");
            Self {
                window,
                library,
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

        fn add(&self, paths: &[&Path]) -> Value {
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

        assert_eq!(added, Value::Null);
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

        let added = app.invoke(
            "library_add",
            json!({"paths": [music.join("b.mp3")], "beforeEntryId": entry_of_c}),
        );

        assert_eq!(added, Value::Null);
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
    fn an_add_is_refused_whole_with_the_reason_for_each_path_that_cant_be_added() {
        let app = TestApp::new();
        let music = app.music(&["Help"]);
        let nowhere = app.dir.path().join("nowhere");
        let goes_up = music.join("..").join("music");

        let refused = app.add(&[&music, &nowhere, Path::new("music"), &goes_up]);

        assert_eq!(
            refused,
            json!({"kind": "pathsRefused", "paths": [
                {"path": nowhere, "reason": "notFound"},
                {"path": "music", "reason": "notAbsolute"},
                {"path": goes_up, "reason": "notAbsolute"},
            ]})
        );
        assert_eq!(app.page("", 0)["total"], 0);
    }

    #[test]
    fn an_empty_path_is_refused() {
        let app = TestApp::new();

        let refused = app.add(&[Path::new("")]);

        assert_eq!(
            refused,
            json!({"kind": "pathsRefused", "paths": [{"path": "", "reason": "notAbsolute"}]})
        );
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
        assert_eq!(app.add(&[&music]), Value::Null);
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

        let spellings = checked_paths(vec![
            music.join(""),
            music.join("."),
            music.join("Help.mp3"),
        ])
        .unwrap();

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
        assert_eq!(app.add(&[&music]), Value::Null);
        app.wait_for_total(1);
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
