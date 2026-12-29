//! Every folder and file the app writes to. They all live under one root, so pointing the root
//! somewhere else isolates a whole run.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Debug builds put the whole root here when it's set, so each worktree and test run gets its
/// own data. Release builds ignore it.
pub const DATA_DIR_OVERRIDE: &str = "STREAMLINE_DATA_DIR";

#[derive(Debug, Clone)]
pub struct AppPaths {
    root: PathBuf,
}

impl AppPaths {
    /// The OS's local data folder for `identifier`, or the debug override. `None` when the OS
    /// has no data folder for this user.
    pub fn resolve(identifier: &str) -> Option<Self> {
        Self::pick(
            cfg!(debug_assertions),
            std::env::var_os(DATA_DIR_OVERRIDE),
            dirs::data_local_dir(),
            identifier,
        )
    }

    pub fn under(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn pick(
        allow_override: bool,
        data_dir_override: Option<OsString>,
        os_data_dir: Option<PathBuf>,
        identifier: &str,
    ) -> Option<Self> {
        match data_dir_override.filter(|root| allow_override && !root.is_empty()) {
            Some(root) => Some(Self::under(root)),
            None => os_data_dir.map(|data_dir| Self::under(data_dir.join(identifier))),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Peaks, art, and unpacked and compiled plugins. Safe to delete.
    pub fn cache(&self) -> PathBuf {
        self.root.join("cache")
    }

    pub fn logs(&self) -> PathBuf {
        self.root.join("logs")
    }

    pub fn db(&self) -> PathBuf {
        self.root.join("streamline.db")
    }

    /// Installed plugin packages, copied here on install.
    pub fn plugins(&self) -> PathBuf {
        self.root.join("plugins")
    }

    /// Packages the user drops in by hand.
    pub fn plugin_drop_in(&self) -> PathBuf {
        self.plugins().join("drop-in")
    }

    /// The folder that every plugin has for itself, by its id.
    pub fn plugin_data(&self) -> PathBuf {
        self.root.join("plugin-data")
    }

    pub fn plugin_unpack_cache(&self) -> PathBuf {
        self.cache().join("plugins")
    }

    pub fn plugin_compile_cache(&self) -> PathBuf {
        self.cache().join("compiled-plugins")
    }

    /// WebKit and WebView2 storage and cache.
    pub fn webview(&self) -> PathBuf {
        self.root.join("webview")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDENTIFIER: &str = "com.example.App";

    fn os_data_dir() -> Option<PathBuf> {
        Some(PathBuf::from("/home/dj/.local/share"))
    }

    #[test]
    fn root_is_the_identifier_folder_in_the_os_data_folder() {
        let paths = AppPaths::pick(true, None, os_data_dir(), IDENTIFIER).unwrap();
        assert_eq!(
            paths.root(),
            Path::new("/home/dj/.local/share/com.example.App")
        );
    }

    #[test]
    fn override_replaces_the_root_in_debug_builds() {
        let paths = AppPaths::pick(
            true,
            Some("/work/tree/.data".into()),
            os_data_dir(),
            IDENTIFIER,
        )
        .unwrap();
        assert_eq!(paths.root(), Path::new("/work/tree/.data"));
    }

    #[test]
    fn release_builds_ignore_the_override() {
        let paths = AppPaths::pick(
            false,
            Some("/work/tree/.data".into()),
            os_data_dir(),
            IDENTIFIER,
        )
        .unwrap();
        assert_eq!(
            paths.root(),
            Path::new("/home/dj/.local/share/com.example.App")
        );
    }

    #[test]
    fn empty_override_is_ignored() {
        let paths = AppPaths::pick(true, Some("".into()), os_data_dir(), IDENTIFIER).unwrap();
        assert_eq!(
            paths.root(),
            Path::new("/home/dj/.local/share/com.example.App")
        );
    }

    #[test]
    fn no_data_folder_without_an_os_folder_or_override() {
        assert!(AppPaths::pick(true, None, None, IDENTIFIER).is_none());
    }

    #[test]
    fn every_path_lives_under_the_root() {
        let paths = AppPaths::under("/data");
        assert_eq!(paths.cache(), Path::new("/data/cache"));
        assert_eq!(paths.logs(), Path::new("/data/logs"));
        assert_eq!(paths.db(), Path::new("/data/streamline.db"));
        assert_eq!(paths.plugins(), Path::new("/data/plugins"));
        assert_eq!(paths.plugin_drop_in(), Path::new("/data/plugins/drop-in"));
        assert_eq!(paths.plugin_data(), Path::new("/data/plugin-data"));
        assert_eq!(
            paths.plugin_unpack_cache(),
            Path::new("/data/cache/plugins")
        );
        assert_eq!(
            paths.plugin_compile_cache(),
            Path::new("/data/cache/compiled-plugins")
        );
        assert_eq!(paths.webview(), Path::new("/data/webview"));
    }

    #[test]
    fn resolve_finds_a_root_for_this_user() {
        assert!(AppPaths::resolve(IDENTIFIER).is_some());
    }
}
