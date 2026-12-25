//! `streamline:library@1`: the songs of the user, in lists. There is one instance, [`INSTANCE`], and
//! the functions take its id first.
//!
//! When the app starts, a plugin can be there before the library is. A command is
//! [`Unavailable`](crate::CallError::Unavailable) then, so wait with the first one until the library
//! shows its state.
//!
//! `docs/plugins/interfaces.md` says what the commands, the fields and the events mean, and with which
//! reasons a command can fail.

use serde::Deserialize;

pub use crate::bindings::streamline::library::client::{
    add_files, delete_files, find_songs, read_list, remove_songs, stop_adding,
};
pub use crate::bindings::streamline::library::types::{
    AddOutcome, AddRequest, DeleteOutcome, Entry, FailedDelete, ListQuery, Page, RefusedPath, Song,
    SongRef,
};
use crate::state;

pub const INTERFACE: &str = "streamline:library@1";
pub const INSTANCE: &str = "library";
/// The list with every song. The others are the [`Folder`]s in the state.
pub const ALL_MEDIA: &str = "all-media";

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[non_exhaustive]
pub struct State {
    /// A tree, in the order of the user.
    pub folders: Vec<Folder>,
    /// Goes up with every change of a folder or a list.
    pub revision: u64,
    /// The adds that run or wait, in the order in which they are done.
    pub imports: Vec<Import>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[non_exhaustive]
pub struct Folder {
    pub id: String,
    pub name: String,
    pub children: Vec<Folder>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Import {
    pub id: u64,
    /// `waiting`, `adding`, `diskMissing` or `failed`. More can come.
    pub state: String,
    /// `None` until the files are counted.
    pub total: Option<u64>,
    pub done: u64,
    pub already_there: u64,
    /// The folders that couldn't be read.
    pub unreadable: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(
    tag = "name",
    content = "payload",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[non_exhaustive]
pub enum Event {
    #[non_exhaustive]
    ListsChanged {
        revision: u64,
        /// `None` when it can be any of them.
        folder_ids: Option<Vec<String>>,
    },
}

impl Event {
    /// `None` for an event of another interface, and for one that this version of the SDK doesn't
    /// know.
    pub fn read(event: &state::Event) -> Option<Self> {
        event.read_as(INTERFACE)
    }
}
