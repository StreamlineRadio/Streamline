//! `streamline:library@1`: the songs of the user, in lists. There is one instance, [`INSTANCE`], and
//! the functions take its id first.
//!
//! When the app starts, a plugin can be there before the library is. A command is
//! [`Unavailable`](crate::CallError::Unavailable) then, so wait with the first one until the library
//! shows its state.
//!
//! `docs/plugins/interfaces.md` says what the commands, the fields and the events mean, and with which
//! reasons a command can fail.

pub use crate::bindings::streamline::library::client::{
    add_files, delete_files, find_songs, read_list, remove_songs, stop_adding,
};
pub use crate::bindings::streamline::library::types::{
    AddOutcome, AddRequest, DeleteOutcome, Entry, FailedDelete, ListQuery, Page, RefusedPath, Song,
    SongRef,
};
pub use crate::interfaces::library::*;

pub const INSTANCE: &str = "library";
/// The list with every song. The others are the [`Folder`]s in the state.
pub const ALL_MEDIA: &str = "all-media";
