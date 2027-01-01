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

pub use crate::bindings::streamline::library::client::{
    add_entries, add_files, create_folder, delete_files, delete_folder, find_songs, move_entries,
    move_folder, read_list, remove_entries, remove_songs, rename_folder, stop_adding,
};
pub use crate::bindings::streamline::library::types::{
    AddEntriesRequest, AddOutcome, AddRequest, DeleteOutcome, Entry, FailedDelete, ListQuery,
    MoveEntriesRequest, MoveFolderRequest, Page, RefusedPath, Song, SongRef,
};
pub use crate::interfaces::library::*;

pub const INSTANCE: &str = "library";
/// The list with every song. The others are the [`Folder`]s in the state.
pub const ALL_MEDIA: &str = "all-media";
