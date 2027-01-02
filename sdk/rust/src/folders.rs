//! Where the folders of the user are, and a folder for the plugin itself, `streamline:host/folders`.
//!
//! What a plugin opens with `std::fs` has a full path, and there is no `HOME` to begin one with. So
//! begin it with a folder from here:
//!
//! ```ignore
//! std::fs::write(folders::own().join("seen.json"), text)?;
//! ```
//!
//! The standard library of a plugin only splits a path at `/`, and Windows writes `\`. The paths from
//! here have a `/`, so `join`, `parent`, `file_name` and `create_dir_all` work with them on every
//! system. [`path_from`] does that for a path that you get as a text.

use std::path::PathBuf;

use crate::bindings::streamline::host::folders as host;

/// The folder of the plugin itself, for all its windows together. No other plugin has the same one, and
/// it is there when you get this. An update of the plugin keeps it. A user who removes the plugin
/// chooses whether it stays.
///
/// When the app can't make it, what you do in it fails with an error, and the log says why.
pub fn own() -> PathBuf {
    // What is in an empty path isn't full, so opening that is an error.
    host::own().as_deref().map(path_from).unwrap_or_default()
}

/// The home folder of the user, such as `/home/alice` or `C:/Users/alice`.
///
/// `None` when the system doesn't have such a folder, or when it isn't there. That goes for the other
/// folders of the user too. On Linux a computer without a desktop only has this one.
pub fn home() -> Option<PathBuf> {
    host::home().as_deref().map(path_from)
}

/// Where the user has music. `None` as in [`home`].
pub fn music() -> Option<PathBuf> {
    host::music().as_deref().map(path_from)
}

/// Where the user has documents. `None` as in [`home`].
pub fn documents() -> Option<PathBuf> {
    host::documents().as_deref().map(path_from)
}

/// Where the browser puts what the user downloads. `None` as in [`home`].
pub fn downloads() -> Option<PathBuf> {
    host::downloads().as_deref().map(path_from)
}

/// A path that is a text, such as one that the user typed or one in a file. On Windows it becomes one
/// that `std` can split: `C:\Music\a.mp3` is `C:/Music/a.mp3` then, and `\\server\music` is
/// `\\server/music`.
///
/// A path that starts with `/` stays as it is, because on Linux and macOS a name can have a `\` in it.
pub fn path_from(text: &str) -> PathBuf {
    if text.starts_with('/') {
        return text.into();
    }
    let server = if text.starts_with(r"\\") { r"\\" } else { "" };
    (server.to_owned() + &text[server.len()..].replace('\\', "/")).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plugin splits a path like Linux does, also on Windows. The tests of the app do this in a plugin
    /// there.
    #[cfg(not(windows))]
    #[test]
    fn a_path_of_windows_can_be_split() {
        for (text, parent, name) in [
            (r"C:\Music\a.mp3", "C:/Music", "a.mp3"),
            ("C:/Music/a.mp3", "C:/Music", "a.mp3"),
            (r"C:\Music/2026\a.mp3", "C:/Music/2026", "a.mp3"),
            (r"D:\a.mp3", "D:", "a.mp3"),
            (r"\\server\music\a.mp3", r"\\server/music", "a.mp3"),
            (r"jingles\a.mp3", "jingles", "a.mp3"),
            ("/home/alice/a.mp3", "/home/alice", "a.mp3"),
        ] {
            let path = path_from(text);
            assert_eq!(path.parent().unwrap().to_str(), Some(parent), "{text}");
            assert_eq!(path.file_name().unwrap().to_str(), Some(name), "{text}");
        }
        assert_eq!(path_from(r"D:\").to_str(), Some("D:/"));
        assert_eq!(path_from(r"D:\").join("a.mp3").to_str(), Some("D:/a.mp3"));
    }

    #[test]
    fn a_name_on_linux_and_macos_keeps_its_backslash() {
        let path = path_from(r"/home/alice/AC\DC.mp3");
        assert_eq!(path.to_str(), Some(r"/home/alice/AC\DC.mp3"));
    }
}
