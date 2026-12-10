//! System commands: web links, the file manager, the logs folder, OS info and native file
//! pickers. They run on the async runtime, never on the main thread.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use specta::Type;
use streamline_core::paths::AppPaths;
use tauri::{AppHandle, Runtime, State, Url, Window};
use tauri_plugin_dialog::{DialogExt, FileDialogBuilder, FilePath};
use tauri_plugin_opener::OpenerExt;
use tokio::sync::oneshot;

/// Opens an http or https link in the default browser.
#[tauri::command]
pub async fn open_url<R: Runtime>(app: AppHandle<R>, url: String) -> Result<(), String> {
    let url = web_url(&url)?;
    app.opener()
        .open_url(url.as_str(), None::<&str>)
        .map_err(|err| err.to_string())
}

/// Shows a file or folder in the system file manager.
#[tauri::command]
pub async fn reveal_path<R: Runtime>(app: AppHandle<R>, path: PathBuf) -> Result<(), String> {
    app.opener()
        .reveal_item_in_dir(absolute(path)?)
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn open_logs_folder<R: Runtime>(
    app: AppHandle<R>,
    paths: State<'_, AppPaths>,
) -> Result<(), String> {
    app.opener()
        .open_path(paths.logs().to_string_lossy(), None::<&str>)
        .map_err(|err| err.to_string())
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
    let info = os_info::get();
    OsInfo {
        name: info.os_type().to_string(),
        version: info.version().to_string(),
        arch: std::env::consts::ARCH.to_owned(),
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
    filters: Vec<FileFilter>,
    multiple: bool,
) -> Result<Vec<PathBuf>, String> {
    let mut dialog = app.dialog().file().set_parent(&window);
    for filter in &filters {
        let extensions: Vec<&str> = filter.extensions.iter().map(String::as_str).collect();
        dialog = dialog.add_filter(&filter.name, &extensions);
    }
    picked(dialog, |dialog, send| {
        if multiple {
            dialog.pick_files(|files| send(files.unwrap_or_default()));
        } else {
            dialog.pick_file(|file| send(file.into_iter().collect()));
        }
    })
    .await
}

/// Lets the user pick one folder, or several with `multiple`. Empty when they cancel.
#[tauri::command]
pub async fn pick_folders<R: Runtime>(
    app: AppHandle<R>,
    window: Window<R>,
    multiple: bool,
) -> Result<Vec<PathBuf>, String> {
    let dialog = app.dialog().file().set_parent(&window);
    picked(dialog, |dialog, send| {
        if multiple {
            dialog.pick_folders(|folders| send(folders.unwrap_or_default()));
        } else {
            dialog.pick_folder(|folder| send(folder.into_iter().collect()));
        }
    })
    .await
}

type SendPicked = Box<dyn FnOnce(Vec<FilePath>) + Send>;

/// The dialog plugin answers through a callback. This awaits it, so no thread waits on the
/// dialog.
async fn picked<R: Runtime>(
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

fn web_url(url: &str) -> Result<Url, String> {
    let parsed = Url::parse(url).map_err(|err| format!("not a valid URL: {err}"))?;
    match parsed.scheme() {
        "http" | "https" => Ok(parsed),
        scheme => Err(format!("only http and https links open, not {scheme}:")),
    }
}

fn absolute(path: PathBuf) -> Result<PathBuf, String> {
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(format!("not an absolute path: {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn reveal_needs_an_absolute_path() {
        let root = std::env::temp_dir();
        assert_eq!(absolute(root.clone()), Ok(root));
        assert!(absolute(PathBuf::from("logs/streamline.log")).is_err());
    }
}
