//! System commands: web links, the file manager, the logs and plugin folders, OS info and native file
//! pickers. They never run on the main thread. The calls that can block (the file manager, the
//! OS lookups) go to the blocking pool, so they never hold up a worker of the shared runtime.

use std::fs;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use specta::Type;
use streamline_core::paths::AppPaths;
use streamline_core::toasts::{Toast, Toasts};
use streamline_plugin_host::ModuleLifecycle;
use tauri::{AppHandle, Runtime, State, Url, Window};
use tauri_plugin_dialog::{DialogExt, FileDialogBuilder, FilePath};
use tauri_plugin_opener::OpenerExt;
use tokio::sync::oneshot;

use crate::plugin_installs::name_of;

/// Opens an http or https link in the default browser.
#[tauri::command]
pub async fn open_url(url: String) -> Result<(), String> {
    open_web_url(web_url(&url)?).await
}

/// The pages the Help menu links to. The webview names one, and the URL stays here.
#[derive(Debug, Clone, Copy, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum HelpLink {
    Documentation,
    ReportIssue,
    Releases,
}

impl HelpLink {
    fn url(self) -> &'static str {
        match self {
            Self::Documentation => concat!(env!("CARGO_PKG_REPOSITORY"), "#readme"),
            Self::ReportIssue => concat!(env!("CARGO_PKG_REPOSITORY"), "/issues/new"),
            Self::Releases => concat!(env!("CARGO_PKG_REPOSITORY"), "/releases/latest"),
        }
    }
}

/// Opens a page of the Help menu in the default browser.
#[tauri::command]
pub async fn open_help_link(toasts: State<'_, Arc<Toasts>>, link: HelpLink) -> Result<(), String> {
    let opened = open_web_url(web_url(link.url())?).await;
    report_open(&toasts, Toast::warning("help_open_link_failed"), opened)
}

/// A page or folder that doesn't open gets a toast on top of the error, since nothing else tells the
/// user.
fn report_open(toasts: &Toasts, failed: Toast, opened: Result<(), String>) -> Result<(), String> {
    if let Err(err) = &opened {
        tracing::warn!(%err, "cannot open a page or folder");
        toasts.raise(failed);
    }
    opened
}

async fn open_web_url(url: Url) -> Result<(), String> {
    blocking(move || open_link(&url)).await?
}

/// A web link in the default browser. A link is not a path: the opener's `open_path` asks for the
/// metadata of the file first, so it has its own function here.
///
/// On Linux the program that opens it does not get the variable the app set for its own web view
/// (see `graphics`).
#[cfg(target_os = "linux")]
fn open_link(url: &Url) -> Result<(), String> {
    crate::graphics::open(url.as_str()).map_err(|err| err.to_string())
}

#[cfg(not(target_os = "linux"))]
fn open_link(url: &Url) -> Result<(), String> {
    tauri_plugin_opener::open_url(url.as_str(), None::<&str>).map_err(|err| err.to_string())
}

/// A folder in the default file manager. It has to be there, on every platform, so a missing one
/// is an error and not a file manager that shows an error of its own.
#[cfg(target_os = "linux")]
fn open_folder(path: &Path) -> Result<(), String> {
    path.metadata().map_err(|err| err.to_string())?;
    crate::graphics::open(path).map_err(|err| err.to_string())
}

#[cfg(not(target_os = "linux"))]
fn open_folder(path: &Path) -> Result<(), String> {
    tauri_plugin_opener::open_path(path, None::<&str>).map_err(|err| err.to_string())
}

/// Shows a file or folder in the system file manager.
#[tauri::command]
pub async fn reveal_path<R: Runtime>(app: AppHandle<R>, path: PathBuf) -> Result<(), String> {
    let path = absolute(path)?;
    blocking(move || {
        app.opener()
            .reveal_item_in_dir(path)
            .map_err(|err| err.to_string())
    })
    .await?
}

#[tauri::command]
pub async fn open_logs_folder(
    paths: State<'_, AppPaths>,
    toasts: State<'_, Arc<Toasts>>,
) -> Result<(), String> {
    let logs = paths.logs();
    let opened = blocking(move || {
        open_folder(&logs)
            .map_err(|err| format!("cannot open the logs folder {}: {err}", logs.display()))
    })
    .await?;
    report_open(&toasts, Toast::warning("help_open_logs_failed"), opened)
}

/// Opens the folder that the user puts plugins in. It is made first when it isn't there yet.
#[tauri::command]
pub async fn plugin_folder_open(
    paths: State<'_, AppPaths>,
    toasts: State<'_, Arc<Toasts>>,
) -> Result<(), String> {
    let plugins = paths.plugin_drop_in();
    let opened = blocking(move || {
        fs::create_dir_all(&plugins)
            .map_err(|err| err.to_string())
            .and_then(|()| open_folder(&plugins))
            .map_err(|err| format!("cannot open the plugin folder {}: {err}", plugins.display()))
    })
    .await?;
    report_open(&toasts, Toast::warning("plugin_folder_open_failed"), opened)
}

/// Opens the folder that a plugin has for its own files. It is made first when it isn't there yet.
#[tauri::command]
pub async fn plugin_own_folder_open(
    lifecycle: State<'_, Arc<ModuleLifecycle>>,
    toasts: State<'_, Arc<Toasts>>,
    module_id: String,
) -> Result<(), String> {
    let opened = {
        let (lifecycle, module_id) = (Arc::clone(&lifecycle), module_id.clone());
        blocking(move || {
            open_own_folder(&lifecycle, &module_id, |folder| {
                let is_macos = cfg!(target_os = "macos");
                show_own_folder(folder, is_macos, open_folder, reveal_folder)
            })
        })
        .await?
    };
    let failed = Toast::warning("plugin_own_folder_open_failed")
        .param("name", name_of(&lifecycle, &module_id));
    report_open(&toasts, failed, opened)
}

/// The webview names the plugin, and only the host says where its folder is.
fn open_own_folder(
    lifecycle: &ModuleLifecycle,
    module_id: &str,
    open: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    let folder = lifecycle
        .make_own_folder(module_id)
        .map_err(|err| format!("cannot open the folder of the plugin {module_id}: {err}"))?;
    open(&folder).map_err(|err| {
        format!(
            "cannot open the folder {} of the plugin {module_id}: {err}",
            folder.display()
        )
    })
}

/// A plugin id can end the way the name of an app does, such as `com.alice.app`. A folder name that
/// macOS takes for an app is shown in Finder, so on macOS every folder of a plugin is.
fn show_own_folder(
    folder: &Path,
    is_macos: bool,
    open: impl FnOnce(&Path) -> Result<(), String>,
    reveal: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    if is_macos {
        reveal(folder)
    } else {
        open(folder)
    }
}

/// Shows a folder selected in the system file manager. On macOS only a folder that isn't there is an
/// error, because Finder gives no answer.
fn reveal_folder(path: &Path) -> Result<(), String> {
    tauri_plugin_opener::reveal_item_in_dir(path).map_err(|err| err.to_string())
}

#[derive(Debug, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct OsInfo {
    name: String,
    version: String,
    arch: String,
}

#[tauri::command]
pub async fn os_info() -> OsInfo {
    blocking(|| {
        let info = os_info::get();
        OsInfo {
            name: info.os_type().to_string(),
            version: info.version().to_string(),
            arch: std::env::consts::ARCH.to_owned(),
        }
    })
    .await
    .expect("the OS lookup does not panic")
}

/// What the last file or folder dialog returned. A command that opens a path the webview names
/// takes one of these or of the last drops, so the webview can't open a path the user didn't hand
/// it.
#[derive(Default)]
pub struct PickedPaths(Mutex<Vec<PathBuf>>);

impl PickedPaths {
    /// Takes the paths of a new pick in place of the last one's.
    pub fn set(&self, paths: Vec<PathBuf>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = paths;
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|picked| picked == path)
    }
}

#[derive(Debug, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct FileFilter {
    name: String,
    /// Without the dot: `mp3`, not `.mp3`.
    extensions: Vec<String>,
}

/// Lets the user pick one file, or several with `multiple`. Empty when they cancel.
#[tauri::command]
pub async fn pick_files<R: Runtime>(
    app: AppHandle<R>,
    window: Window<R>,
    picked_paths: State<'_, Arc<PickedPaths>>,
    filters: Vec<FileFilter>,
    multiple: bool,
) -> Result<Vec<PathBuf>, String> {
    let mut dialog = app.dialog().file().set_parent(&window);
    for filter in &filters {
        filter.validate()?;
        let extensions: Vec<&str> = filter.extensions.iter().map(String::as_str).collect();
        dialog = dialog.add_filter(&filter.name, &extensions);
    }
    let files = picked(dialog, |dialog, send| {
        if multiple {
            dialog.pick_files(|files| send(files.unwrap_or_default()));
        } else {
            dialog.pick_file(|file| send(file.into_iter().collect()));
        }
    })
    .await?;
    picked_paths.set(files.clone());
    Ok(files)
}

/// Lets the user pick one folder, or several with `multiple`. Empty when they cancel.
#[tauri::command]
pub async fn pick_folders<R: Runtime>(
    app: AppHandle<R>,
    window: Window<R>,
    picked_paths: State<'_, Arc<PickedPaths>>,
    multiple: bool,
) -> Result<Vec<PathBuf>, String> {
    let dialog = app.dialog().file().set_parent(&window);
    let folders = picked(dialog, |dialog, send| {
        if multiple {
            dialog.pick_folders(|folders| send(folders.unwrap_or_default()));
        } else {
            dialog.pick_folder(|folder| send(folder.into_iter().collect()));
        }
    })
    .await?;
    picked_paths.set(folders.clone());
    Ok(folders)
}

impl FileFilter {
    fn validate(&self) -> Result<(), String> {
        if self.extensions.is_empty() {
            return Err(format!("the {} filter has no extensions", self.name));
        }
        for extension in &self.extensions {
            let valid = !extension.is_empty()
                && !extension.starts_with('.')
                && !extension.contains(['/', '\\', '*']);
            if !valid {
                return Err(format!(
                    "{extension:?} is not an extension: use `mp3`, not `.mp3` or `*.mp3`"
                ));
            }
        }
        Ok(())
    }
}

pub(crate) type SendPicked = Box<dyn FnOnce(Vec<FilePath>) + Send>;

/// The dialog plugin answers through a callback. This awaits it, so no thread waits on the
/// dialog.
pub(crate) async fn picked<R: Runtime>(
    dialog: FileDialogBuilder<R>,
    show: impl FnOnce(FileDialogBuilder<R>, SendPicked),
) -> Result<Vec<PathBuf>, String> {
    let (sender, receiver) = oneshot::channel();
    show(
        dialog,
        Box::new(move |files| {
            let _ = sender.send(files);
        }),
    );
    let files = receiver.await.map_err(|err| err.to_string())?;
    files
        .into_iter()
        .map(|file| file.into_path().map_err(|err| err.to_string()))
        .collect()
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|err| err.to_string())
}

fn web_url(url: &str) -> Result<Url, String> {
    let parsed = Url::parse(url).map_err(|err| format!("not a valid URL: {err}"))?;
    match parsed.scheme() {
        "http" | "https" => Ok(parsed),
        scheme => Err(format!("only http and https links open, not {scheme}:")),
    }
}

fn absolute(path: PathBuf) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err(format!("not an absolute path: {}", path.display()));
    }
    if is_network_path(&path) {
        return Err(format!("not a local path: {}", path.display()));
    }
    Ok(path)
}

/// Any path on Windows that isn't on a drive letter: a network share, a device, or another `\\?\`
/// path, since `\\?\GLOBALROOT\Device\Mup` also leads to the network. Opening one the webview names
/// would send the user's Windows credentials to whatever server it points at.
pub fn is_network_path(path: &Path) -> bool {
    matches!(
        path.components().next(),
        Some(Component::Prefix(prefix))
            if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_installs::tests::{JINGLES, Rig};
    use streamline_core::store::{Store, StoreMessage};
    use streamline_core::toasts;
    use tauri::Manager;

    #[test]
    fn web_links_open() {
        assert!(web_url("https://example.com/docs").is_ok());
        assert!(web_url("http://localhost:8080/").is_ok());
    }

    #[test]
    fn other_schemes_are_refused() {
        for url in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "smb://server/share",
            "mailto:dj@example.com",
        ] {
            assert!(web_url(url).is_err(), "{url} opened");
        }
    }

    #[test]
    fn text_that_is_no_url_is_refused() {
        assert!(web_url("example.com").is_err());
        assert!(web_url("").is_err());
    }

    #[test]
    fn help_links_are_web_links_into_the_repository() {
        let repository = env!("CARGO_PKG_REPOSITORY");
        for link in [
            HelpLink::Documentation,
            HelpLink::ReportIssue,
            HelpLink::Releases,
        ] {
            let url = web_url(link.url()).expect("a help link is a web link");
            assert!(
                url.as_str().starts_with(repository),
                "{url} is not in {repository}"
            );
        }
    }

    #[test]
    fn help_links_go_to_three_different_pages() {
        let urls = [
            HelpLink::Documentation.url(),
            HelpLink::ReportIssue.url(),
            HelpLink::Releases.url(),
        ];
        assert_eq!(
            urls.iter().collect::<std::collections::HashSet<_>>().len(),
            urls.len()
        );
    }

    fn open_toasts(store: &Store) -> serde_json::Value {
        let messages = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(store.subscribe(1).messages());
        match messages.into_iter().next() {
            Some(StoreMessage::Snapshot { entries, .. }) => entries
                .into_iter()
                .find(|entry| entry.interface == toasts::INTERFACE)
                .map(|entry| entry.state["open"].clone())
                .unwrap_or_default(),
            other => panic!("expected a snapshot, got {other:?}"),
        }
    }

    #[test]
    fn a_page_that_cannot_open_raises_a_warning_and_still_reports_the_error() {
        let store = Arc::new(Store::new(1));
        let toasts = Toasts::new(Arc::clone(&store));

        let reported = report_open(
            &toasts,
            Toast::warning("help_open_link_failed"),
            Err("no browser".to_owned()),
        );

        assert_eq!(reported, Err("no browser".to_owned()));
        let open = open_toasts(&store);
        assert_eq!(open.as_array().map(Vec::len), Some(1), "{open}");
        assert_eq!(open[0]["kind"], "warning");
        assert_eq!(open[0]["messageKey"], "help_open_link_failed");
    }

    #[test]
    fn the_logs_folder_that_cannot_open_has_a_warning_of_its_own() {
        let store = Arc::new(Store::new(1));
        let toasts = Toasts::new(Arc::clone(&store));

        let _ = report_open(
            &toasts,
            Toast::warning("help_open_logs_failed"),
            Err("no file manager".to_owned()),
        );

        let open = open_toasts(&store);
        assert_eq!(open[0]["messageKey"], "help_open_logs_failed");
    }

    #[test]
    fn a_folder_that_is_not_there_is_not_opened() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("logs");

        let opened = open_folder(&missing);

        assert!(opened.is_err(), "{opened:?}");
    }

    #[test]
    fn the_folder_that_opens_for_a_plugin_is_its_own_one() {
        let rig = Rig::new();
        rig.install("1.0.0");
        let mut opened = Vec::new();

        let done = open_own_folder(&rig.lifecycle, JINGLES, |folder| {
            opened.push(folder.to_owned());
            Ok(())
        });

        assert_eq!(done, Ok(()));
        let own = rig.folder.path().join("plugin-data").join(JINGLES);
        assert!(own.is_dir());
        assert_eq!(opened, [own]);
    }

    #[test]
    fn nothing_opens_for_an_id_that_is_not_installed() {
        let rig = Rig::new();
        rig.install("1.0.0");

        for id in ["com.alice.unknown", "streamline.deck", "../unpacked"] {
            let refused = open_own_folder(&rig.lifecycle, id, |folder| {
                panic!("{} opened", folder.display())
            });

            assert!(refused.is_err(), "{id}: {refused:?}");
        }
        assert!(!rig.folder.path().join("plugin-data").exists());
    }

    #[test]
    fn a_folder_of_a_plugin_that_the_file_manager_does_not_take_is_an_error_that_names_it() {
        let rig = Rig::new();
        rig.install("1.0.0");

        let failed = open_own_folder(&rig.lifecycle, JINGLES, |_| {
            Err("no file manager".to_owned())
        });

        let failed = failed.unwrap_err();
        let own = rig.folder.path().join("plugin-data").join(JINGLES);
        assert!(failed.contains("no file manager"), "{failed}");
        assert!(failed.contains(&own.display().to_string()), "{failed}");
    }

    #[test]
    fn a_folder_of_a_plugin_that_cannot_open_raises_a_warning_with_the_name_of_the_plugin() {
        let rig = Rig::new();
        rig.install("1.0.0");
        // So it can't be made, and no file manager is asked.
        fs::write(rig.folder.path().join("plugin-data"), "in the way").unwrap();
        let app = tauri::test::mock_app();
        app.manage(Arc::clone(&rig.lifecycle));
        app.manage(Arc::clone(&rig.toasts));

        let answer = tauri::async_runtime::block_on(plugin_own_folder_open(
            app.state(),
            app.state(),
            JINGLES.to_owned(),
        ));

        assert!(answer.is_err(), "{answer:?}");
        assert_eq!(rig.messages(), ["plugin_own_folder_open_failed"]);
        let message = &rig.field(toasts::INTERFACE)[0];
        assert_eq!(message["params"]["name"], "\u{2068}Jingles\u{2069}");
    }

    #[test]
    fn macos_shows_the_folder_of_a_plugin_in_finder_and_never_opens_it() {
        let own = Path::new("/data/plugin-data/com.alice.app");
        let mut shown = Vec::new();

        let done = show_own_folder(
            own,
            true,
            |folder| panic!("{} opened", folder.display()),
            |folder| {
                shown.push(folder.to_owned());
                Err("no Finder".to_owned())
            },
        );

        assert_eq!(done, Err("no Finder".to_owned()));
        assert_eq!(shown, [own]);
    }

    #[test]
    fn other_systems_open_the_folder_of_a_plugin() {
        let own = Path::new("/data/plugin-data/com.alice.app");
        let mut opened = Vec::new();

        let done = show_own_folder(
            own,
            false,
            |folder| {
                opened.push(folder.to_owned());
                Ok(())
            },
            |folder| panic!("{} revealed", folder.display()),
        );

        assert_eq!(done, Ok(()));
        assert_eq!(opened, [own]);
    }

    #[test]
    fn a_page_that_opens_raises_no_warning() {
        let store = Arc::new(Store::new(1));
        let toasts = Toasts::new(Arc::clone(&store));

        assert_eq!(
            report_open(&toasts, Toast::warning("help_open_link_failed"), Ok(())),
            Ok(())
        );

        assert_eq!(open_toasts(&store), serde_json::json!([]));
    }

    #[test]
    fn reveal_needs_an_absolute_path() {
        let root = std::env::temp_dir();
        assert_eq!(absolute(root.clone()), Ok(root));
        assert!(absolute(PathBuf::from("logs/streamline.log")).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn reveal_refuses_network_paths() {
        for path in [
            r"\\host\share\song.mp3",
            r"\\?\UNC\host\share\song.mp3",
            r"\\.\pipe\song",
            r"\\?\GLOBALROOT\Device\Mup\host\share\song.mp3",
            "//host/share/song.mp3",
        ] {
            assert!(
                absolute(PathBuf::from(path)).is_err(),
                "{path} was accepted"
            );
        }
        for path in [r"C:\Music\song.mp3", r"\\?\C:\Music\song.mp3"] {
            assert!(absolute(PathBuf::from(path)).is_ok(), "{path} was refused");
        }
    }

    #[test]
    fn a_new_pick_takes_the_place_of_the_last_one() {
        let picked = PickedPaths::default();
        assert!(!picked.contains(Path::new("/music/a.mp3")));

        picked.set(vec![
            PathBuf::from("/music/a.mp3"),
            PathBuf::from("/music/b"),
        ]);
        assert!(picked.contains(Path::new("/music/a.mp3")));
        assert!(picked.contains(Path::new("/music/b")));
        assert!(!picked.contains(Path::new("/music/c.mp3")));

        picked.set(vec![PathBuf::from("/music/c.mp3")]);
        assert!(!picked.contains(Path::new("/music/a.mp3")));
        assert!(picked.contains(Path::new("/music/c.mp3")));

        picked.set(Vec::new());
        assert!(!picked.contains(Path::new("/music/c.mp3")));
    }

    fn filter(extensions: &[&str]) -> FileFilter {
        FileFilter {
            name: "Audio".to_owned(),
            extensions: extensions
                .iter()
                .map(|extension| (*extension).to_owned())
                .collect(),
        }
    }

    #[test]
    fn filters_take_extensions_without_the_dot() {
        assert!(filter(&["mp3", "flac"]).validate().is_ok());
    }

    #[test]
    fn filters_that_match_nothing_are_refused() {
        let cases: [&[&str]; 7] = [
            &[],
            &[""],
            &[".mp3"],
            &["*"],
            &["mp3", "*.flac"],
            &["mp3/flac"],
            &[r"mp3\flac"],
        ];
        for extensions in cases {
            assert!(
                filter(extensions).validate().is_err(),
                "{extensions:?} was accepted"
            );
        }
    }
}
