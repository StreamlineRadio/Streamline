//! `streamline:library@1`: the songs of the user, in lists. There is one instance, [`INSTANCE`], and
//! the functions take its id first.
//!
//! [`read_list`] and [`find_songs`] change nothing, so `read` in the manifest is enough for them.
//! Every other command needs `control`.
//!
//! When the app starts, a plugin can be there before the library is. A command is
//! [`Unavailable`](crate::CallError::Unavailable) then, so wait with the first one until the library
//! shows its state.
//!
//! `docs/plugins/interfaces.md` says what the commands, the fields and the events mean, and with which
//! reasons a command can fail.

use std::path::PathBuf;

pub use crate::bindings::streamline::library::client::{
    add_entries, add_files, create_folder, delete_files, delete_folder, find_songs, move_entries,
    move_folder, read_list, remove_entries, remove_songs, rename_folder, stop_adding,
};
pub use crate::bindings::streamline::library::types::{
    AddEntriesRequest, AddOutcome, AddRequest, DeleteOutcome, Entry, FailedDelete, ListQuery,
    MoveEntriesRequest, MoveFolderRequest, Page, RefusedPath, Song, SongRef,
};
use crate::folders::path_from;
pub use crate::interfaces::library::*;

pub const INSTANCE: &str = "library";
/// The list with every song. The others are the [`Folder`]s in the state.
pub const ALL_MEDIA: &str = "all-media";

impl Song {
    /// Its file, to open with `std::fs`. The `file_name()` and the `parent()` are right on every system,
    /// which they aren't for `path` on Windows.
    ///
    /// The app takes either of them back, as in [`SongRef::Path`].
    pub fn file(&self) -> PathBuf {
        path_from(&self.path)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn the_file_of_a_song_has_a_name_and_a_folder_on_every_system() {
        for (path, folder) in [
            (r"C:\Music\Queen\Bohemian Rhapsody.flac", "C:/Music/Queen"),
            (r"\\server\music\Bohemian Rhapsody.flac", r"\\server/music"),
            ("/home/alice/Bohemian Rhapsody.flac", "/home/alice"),
        ] {
            let song = Song {
                id: "1".to_owned(),
                title: "Bohemian Rhapsody".to_owned(),
                artist: None,
                album: None,
                duration: None,
                path: path.to_owned(),
                missing: false,
            };

            let file = song.file();

            assert_eq!(file.file_name().unwrap(), "Bohemian Rhapsody.flac");
            assert_eq!(file.parent(), Some(Path::new(folder)));
        }
    }
}
