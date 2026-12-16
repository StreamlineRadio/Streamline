//! The music library (LIB-05): the commands that add, scan and remove its folders and search its
//! songs. The folders and the progress of their scans reach the webview through the store, as
//! `streamline:library@1` and `streamline:library-scan@1`. Nothing here changes a music file.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde::Serialize;
use specta::Type;
use streamline_db::song_search::{SearchQuery, SortDirection, SortField};
use streamline_db::songs::Song;
use streamline_library::{FolderError, Library};
use tauri::State;

use crate::deck::file_name;
use crate::system::is_network_path;

/// How many songs one search lists.
const MAX_RESULTS: u32 = 200;
/// Search text is cut to this many characters: more than fits in a search box, and about what
/// [`Library::search`] looks at.
const MAX_SEARCH_CHARS: usize = 2_000;
const SORT: (SortField, SortDirection) = (SortField::Title, SortDirection::Ascending);

#[derive(Debug, PartialEq, Serialize, Type)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LibraryError {
    /// The path is not an absolute path to a folder that is there.
    NotAFolder,
    /// The system doesn't let the app list what is in the folder.
    UnreadableFolder,
    /// The folder is on a Windows network share, and not through a drive letter.
    NetworkPath,
    /// The library has no such folder.
    UnknownFolder,
    /// Too much background work is waiting to scan the folder now. It is in the library.
    ScanRefused,
    Db {
        message: String,
    },
    /// The work stopped on a bug.
    Failed {
        message: String,
    },
}

#[derive(Debug, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LibrarySong {
    id: String,
    title: String,
    artist: Option<String>,
    album: Option<String>,
    duration_sec: Option<f64>,
    path: String,
}

#[derive(Debug, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LibrarySongs {
    songs: Vec<LibrarySong>,
    /// How many songs match, also when the list holds fewer.
    total: u32,
}

/// Adds a folder to the library and starts to scan it. A folder that is already there is scanned
/// again.
#[tauri::command]
pub async fn library_add_folder(
    library: State<'_, Arc<Library>>,
    path: PathBuf,
) -> Result<(), LibraryError> {
    let folder = blocking(move || checked_folder(&path)).await?;
    Ok(library.add_folder(&folder).await?)
}

/// Takes a folder out of the library, and its songs out of search. The files stay as they are.
#[tauri::command]
pub async fn library_remove_folder(
    library: State<'_, Arc<Library>>,
    path: String,
) -> Result<(), LibraryError> {
    library.remove_folder(&path).await.map_err(db_error)
}

/// Scans a folder of the library again, for files that are new, changed or gone.
#[tauri::command]
pub async fn library_scan_folder(
    library: State<'_, Arc<Library>>,
    path: PathBuf,
) -> Result<(), LibraryError> {
    let folder = blocking(move || checked_folder(&path)).await?;
    if library.rescan(&folder).await? {
        Ok(())
    } else {
        Err(LibraryError::UnknownFolder)
    }
}

/// The first songs that have every word of `text` in their title, artist, album or path, by title.
/// Blank text matches every song.
#[tauri::command]
pub async fn library_search(
    library: State<'_, Arc<Library>>,
    text: String,
) -> Result<LibrarySongs, LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || {
        let (sort, direction) = SORT;
        let page = library
            .search(&SearchQuery {
                text: text.chars().take(MAX_SEARCH_CHARS).collect(),
                sort,
                direction,
                offset: 0,
                limit: MAX_RESULTS,
            })
            .map_err(db_error)?;
        Ok(LibrarySongs {
            songs: page.songs.into_iter().map(LibrarySong::from).collect(),
            total: page.total,
        })
    })
    .await
}

impl From<Song> for LibrarySong {
    fn from(song: Song) -> Self {
        Self {
            id: song.id,
            title: song
                .title
                .unwrap_or_else(|| file_name(Path::new(&song.path))),
            artist: song.artist,
            album: song.album,
            duration_sec: song.duration_sec,
            path: song.path,
        }
    }
}

impl From<FolderError> for LibraryError {
    fn from(err: FolderError) -> Self {
        match err {
            FolderError::Database(err) => db_error(err),
            FolderError::ScanRefused(_) => Self::ScanRefused,
        }
    }
}

/// The folder in the one spelling the library keeps, so it can't be in there twice.
fn checked_folder(path: &Path) -> Result<String, LibraryError> {
    if is_network_path(path) {
        return Err(LibraryError::NetworkPath);
    }
    let goes_up = path
        .components()
        .any(|component| component == Component::ParentDir);
    if !path.is_absolute() || goes_up || !path.is_dir() {
        return Err(LibraryError::NotAFolder);
    }
    if path.read_dir().is_err() {
        return Err(LibraryError::UnreadableFolder);
    }
    path.components()
        .collect::<PathBuf>()
        .into_os_string()
        .into_string()
        .map_err(|_| LibraryError::NotAFolder)
}

fn db_error(err: streamline_db::Error) -> LibraryError {
    LibraryError::Db {
        message: err.to_string(),
    }
}

/// Searches and folder checks touch the disk. A panic in them answers with an error: a command
/// that panicked would never answer, and the webview would wait for it forever.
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
        pool: BackgroundPool,
        dir: TempDir,
    }

    impl TestApp {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let db_path = dir.path().join("streamline.db");
            let pool = BackgroundPool::new();
            let library = Library::new(
                streamline_db::open(&db_path).unwrap(),
                Arc::new(Writer::spawn(streamline_db::open(&db_path).unwrap())),
                Arc::new(Store::new(1)),
                pool.clone(),
                Arc::new(ReadGate::new()),
            )
            .unwrap();
            let app = mock_builder()
                .manage(Arc::new(library))
                .invoke_handler(crate::ipc::builder::<MockRuntime>().invoke_handler())
                .build(mock_context(tauri::test::noop_assets()))
                .expect("mock app builds");
            let window = WebviewWindowBuilder::new(&app, "main", Default::default())
                .build()
                .expect("mock webview builds");
            Self { window, pool, dir }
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

        fn search(&self, text: &str) -> Value {
            self.invoke("library_search", json!({"text": text}))
        }

        fn wait_for_total(&self, total: u32) -> Value {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let found = self.search("");
                if found["total"] == total {
                    return found;
                }
                assert!(Instant::now() < deadline, "not {total} songs: {found}");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    #[test]
    fn the_webview_adds_a_folder_searches_its_songs_and_removes_it() {
        let app = TestApp::new();
        let music = app.music(&["Yesterday", "Help"]);

        let added = app.invoke("library_add_folder", json!({"path": music}));
        let all = app.wait_for_total(2);
        let found = app.search("yester");

        assert_eq!(added, Value::Null);
        assert_eq!(all["songs"][0]["title"], "Help");
        assert_eq!(found["total"], 1);
        let song = &found["songs"][0];
        assert_eq!(song["title"], "Yesterday");
        assert_eq!(song["path"], json!(music.join("Yesterday.mp3")));
        assert_eq!(song["id"].as_str().unwrap().len(), 32);

        let removed = app.invoke("library_remove_folder", json!({"path": music}));

        assert_eq!(removed, Value::Null);
        assert_eq!(app.search("")["total"], 0);
        assert!(music.join("Yesterday.mp3").exists());
    }

    #[test]
    fn a_new_song_shows_up_after_the_folder_is_scanned_again() {
        let app = TestApp::new();
        let music = app.music(&["Help"]);
        app.invoke("library_add_folder", json!({"path": music}));
        app.wait_for_total(1);
        app.music(&["Yesterday"]);

        assert_eq!(
            app.invoke("library_scan_folder", json!({"path": music})),
            Value::Null
        );

        app.wait_for_total(2);
    }

    #[test]
    fn only_a_folder_that_is_there_is_added() {
        let app = TestApp::new();
        let music = app.music(&["Help"]);

        for path in [
            PathBuf::from("music"),
            PathBuf::new(),
            app.dir.path().join("elsewhere"),
            music.join("Help.mp3"),
            music.join("..").join("music"),
        ] {
            let refused = app.invoke("library_add_folder", json!({"path": path}));
            assert_eq!(refused, json!({"kind": "notAFolder"}), "{path:?}");
        }
        assert_eq!(app.search("")["total"], 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cant_be_read_is_not_added() {
        use std::os::unix::fs::PermissionsExt;

        let app = TestApp::new();
        let music = app.music(&["Help"]);
        fs::set_permissions(&music, fs::Permissions::from_mode(0o000)).unwrap();

        let refused = app.invoke("library_add_folder", json!({"path": music}));

        assert_eq!(refused, json!({"kind": "unreadableFolder"}));
        fs::set_permissions(&music, fs::Permissions::from_mode(0o755)).unwrap();
        app.invoke("library_add_folder", json!({"path": music}));
        app.wait_for_total(1);
    }

    #[test]
    fn a_folder_has_one_spelling() {
        let app = TestApp::new();
        let music = app.music(&[]);

        assert_eq!(
            checked_folder(&music.join("")),
            Ok(music.to_str().unwrap().to_owned())
        );
        assert_eq!(checked_folder(&music.join(".")), checked_folder(&music));
    }

    #[cfg(windows)]
    #[test]
    fn a_network_share_is_refused() {
        for path in [
            r"\\host\music",
            r"\\?\UNC\host\music",
            r"\\.\pipe\music",
            r"\\?\GLOBALROOT\Device\Mup\host\music",
        ] {
            assert_eq!(
                checked_folder(Path::new(path)),
                Err(LibraryError::NetworkPath),
                "{path}"
            );
        }
    }

    #[test]
    fn only_a_folder_of_the_library_is_scanned_again() {
        let app = TestApp::new();
        let music = app.music(&["Help"]);

        let refused = app.invoke("library_scan_folder", json!({"path": music}));

        assert_eq!(refused, json!({"kind": "unknownFolder"}));
    }

    #[test]
    fn a_folder_whose_scan_has_no_place_is_added_and_can_be_scanned_later() {
        let app = TestApp::new();
        let music = app.music(&["Help"]);
        let places: Vec<_> = (0..Lane::Bulk.queue_limit())
            .map(|_| app.pool.reserve(Lane::Bulk).unwrap())
            .collect();

        for command in ["library_add_folder", "library_scan_folder"] {
            let refused = app.invoke(command, json!({"path": music}));
            assert_eq!(refused, json!({"kind": "scanRefused"}), "{command}");
        }

        drop(places);
        app.invoke("library_scan_folder", json!({"path": music}));
        app.wait_for_total(1);
    }

    #[test]
    fn search_text_is_cut_to_the_cap() {
        let app = TestApp::new();
        let music = app.music(&["Help"]);
        app.invoke("library_add_folder", json!({"path": music}));
        app.wait_for_total(1);
        let padding = " ".repeat(MAX_SEARCH_CHARS - 4);

        assert_eq!(app.search(&format!("help{padding}"))["total"], 1);
        assert_eq!(app.search(&format!("{padding}nope"))["total"], 0);
        // The word past the cap doesn't count.
        assert_eq!(app.search(&format!("help{padding}nope"))["total"], 1);
        assert_eq!(app.search(&"é".repeat(1_000_000))["total"], 0);
    }

    #[test]
    fn a_song_without_a_title_goes_by_its_file_name() {
        let song = Song {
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
            missing: false,
            peaks_key: None,
            analyzed_at: None,
        };

        assert_eq!(LibrarySong::from(song).title, "a.mp3");
    }
}
