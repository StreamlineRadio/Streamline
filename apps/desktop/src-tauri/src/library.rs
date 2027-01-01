//! The library (LIB-05, LIB-13, LIB-09, LIB-14): the commands of the Library window. They page
//! through a list with search, add the files and folders the user picked or dropped to a list, at
//! the bottom or at a spot, stop an add, order a list (move entries to a line, sort all with its
//! undo), move or add entries to another list, remove entries from a list or the library, undo the
//! last change to what is in a list, create, rename, move, order (also sorted by name, with undo) and
//! delete folders, undo the last sort or move of folders, check the files of items, locate a file that moved, and delete files from the
//! device. An add and a locate only take the paths of the last pick or the last drops, so the
//! webview can't have the library open a path the user didn't hand it. The folders
//! and the progress of the adds reach the webview through the store, as `streamline:library@1`.
//! Only "Delete from device" changes a music file.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use same_file::Handle;
use serde::{Deserialize, Serialize};
use specta::Type;
use streamline_core::settings::{SettingKey, SettingValue, Settings};
use streamline_db::songs::Song;
use streamline_library::{
    DeleteFailure, DeleteMode, DeleteReport, FolderChoice, FolderClash, FolderLine, GoBackProblem,
    ImportError, ImportRequest, Item, Library, LocateError, MissingSongs, OnNameClash, PAGE_SIZE,
    PickedPath, SearchQuery, SortDirection, SortField, Spot, Transfer, UndoneSongs,
};
use tauri::State;

use crate::clipboard::TextClipboard;
use crate::deck::file_name;
use crate::decks::Decks;
use crate::file_drop::{DroppedFiles, outermost};
use crate::system::{PickedPaths, is_network_path};

/// Search text is cut to this many characters: more than fits in a search box, and about what
/// [`Library::page`] looks at.
pub const MAX_SEARCH_CHARS: usize = 2_000;

/// A folder name is cut to this many characters, which is what the name box takes.
pub const MAX_FOLDER_NAME_CHARS: usize = 255;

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
    /// The list is not as long as the webview thought, because it changed meanwhile. Nothing
    /// changed.
    ListChanged,
    /// There is no change that can be undone, or not any more.
    NothingToUndo,
    /// A folder there has this name already, ignoring capitals. Nothing changed.
    FolderNameTaken {
        /// The name of the folder that is there.
        name: String,
        /// The first free numbered name, such as `Pop (1)`.
        new_name: String,
        /// False when the folder there is All media, which is never merged into.
        can_merge: bool,
    },
    FolderNameEmpty,
    /// The folder, or the one it would go into, is not there any more.
    FolderGone,
    /// A folder can't go into itself or one of its own subfolders.
    FolderIntoItself,
    /// A folder can't merge into a folder it is in.
    MergeIntoOuterFolder,
    /// The moved folder `name` can't go back to where it was. Nothing changed.
    FolderCannotGoBack {
        name: String,
        problem: LibraryGoBackProblem,
    },
    Db {
        message: String,
    },
    /// The work stopped on a bug.
    Failed {
        message: String,
    },
}

/// Why Undo can't put a moved folder back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum LibraryGoBackProblem {
    /// The folder is not there any more.
    FolderGone,
    /// The folder it was in is not there any more.
    ParentGone,
    /// Its old place has another folder with its name now.
    NameTaken,
    /// It merged, and the folder it merged into or a subfolder that came from it is gone, moved or
    /// has a name in the way.
    NotAllThere,
    /// It merged while songs were being added to it, and the merged folder got more of them since.
    StillAdding,
}

/// The songs that a folder came back without, as they left the merged folder since.
#[derive(Debug, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LibraryMissingSongs {
    folder_name: String,
    count: u32,
}

/// What the undo of a change to what is in a list did.
#[derive(Debug, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LibraryUndoneSongs {
    /// How many songs can't go back, as they are not in the library any more.
    missing: u32,
    /// The list that songs were taken out of: the one they had moved to, or were added to.
    left_folder_id: Option<String>,
}

/// What an add did: it added every path but these.
#[derive(Debug, PartialEq, Serialize, Type)]
pub struct AddOutcome {
    /// The paths that can't be added, each with why. Empty when the whole add went in.
    skipped: Vec<RefusedPath>,
}

/// What an add would run into, so the window can ask before it starts.
#[derive(Debug, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AddCheck {
    /// The paths that are folders, in the order given: the add asks about their subfolders.
    folders: Vec<String>,
    /// The paths that are not, in the order given. A path inside a folder that is dropped too is
    /// in neither list: the add of that folder holds it.
    files: Vec<String>,
    /// The paths that can't be added, with why.
    skipped: Vec<RefusedPath>,
    /// One of those folders holds a folder.
    has_subfolders: bool,
    /// The folders whose name a folder in the list has already, or an earlier one of them gets,
    /// for when they become folders in the list.
    clashes: Vec<LibraryFolderClash>,
}

#[derive(Debug, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LibraryFolderClash {
    path: String,
    /// The name of the folder that is there, or of the earlier added folder.
    name: String,
    /// The first free numbered name, such as `Pop (1)`.
    new_name: String,
    /// False when the folder there is All media, which is never merged into.
    can_merge: bool,
}

/// The answer to the question about a folder whose name is taken.
#[derive(Debug, Clone, PartialEq, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum LibraryFolderChoice {
    /// Add to the folder that is there.
    Merge,
    /// Make a new folder with this name, such as `Pop (1)`.
    Name { name: String },
}

#[derive(Debug, Clone, PartialEq, Deserialize, Type)]
pub struct LibraryPathChoice {
    path: PathBuf,
    choice: LibraryFolderChoice,
}

/// A line between the folders of a level of the tree, which a folder is dropped at.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LibraryFolderLine {
    /// The folder below the line, or `None` for the line below the last one.
    before_folder_id: Option<String>,
}

/// What a rename or move does when a folder there has the name already.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum LibraryOnNameClash {
    /// Refuse with [`LibraryError::FolderNameTaken`].
    Refuse,
    /// Merge into the folder that is there. Only a move can be undone.
    Merge,
    /// Take the first free numbered name, such as `Pop (1)`.
    Number,
}

#[derive(Debug, PartialEq, Serialize, Type)]
pub struct RefusedPath {
    path: String,
    reason: PathProblem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum PathProblem {
    /// Not one of the paths of the last pick or the last drops. It says nothing of whether the path
    /// is there: the disk isn't asked.
    NotHandedOver,
    /// On a Windows network share, and not through a drive letter.
    NetworkPath,
    NotFound,
    /// The system doesn't let the app open it, or it is neither a file nor a folder.
    Unreadable,
    /// A located file that is not of a kind the decoders play.
    NotAudio,
}

/// What "Sort all" sorts by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum LibrarySortField {
    Title,
    Artist,
    Album,
    Length,
    FileName,
    DateAddedToList,
    DateAddedToLibrary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum LibrarySortDirection {
    Ascending,
    Descending,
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
    /// The file is damaged, or of a kind that the app doesn't read, so a deck can't play the song, or
    /// not to its end. False when it is missing.
    unplayable: bool,
    /// A song that is `unplayable` and still plays in part: a deck stops before its end.
    stops_early: bool,
}

#[derive(Debug, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LibraryPage {
    items: Vec<LibraryItem>,
    /// How many items match, over all pages.
    total: u32,
}

/// A page of the list `folder_id` (All media for the whole library), `PAGE_SIZE` items from
/// `offset` on. With search text, the items that have every word of it in their title, artist,
/// album or path, in the order of the list. With `only_marked`, which is off when left out, only
/// the items whose file is missing, or that a deck can't play, or not to its end.
#[tauri::command]
pub async fn library_page(
    library: State<'_, Arc<Library>>,
    folder_id: String,
    text: String,
    offset: u32,
    only_marked: Option<bool>,
) -> Result<LibraryPage, LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || {
        let page = library
            .page(&SearchQuery {
                folder_id,
                text: cut(&text, MAX_SEARCH_CHARS),
                offset,
                limit: PAGE_SIZE,
                only_marked: only_marked.unwrap_or(false),
            })
            .map_err(db_error)?;
        Ok(LibraryPage {
            items: page.items.into_iter().map(LibraryItem::from).collect(),
            total: page.total,
        })
    })
    .await
}

/// Which of the paths are folders, and which of those clash with a folder in the list
/// `folder_id`, for the questions before an add. Only the paths of the last pick or the last
/// drops are looked at, as [`library_add`] does.
#[tauri::command]
pub async fn library_check_add(
    library: State<'_, Arc<Library>>,
    picked_paths: State<'_, Arc<PickedPaths>>,
    dropped_files: State<'_, Arc<DroppedFiles>>,
    folder_id: String,
    paths: Vec<PathBuf>,
) -> Result<AddCheck, LibraryError> {
    refuse_not_handed_over(&paths, &picked_paths, &dropped_files)?;
    let library = Arc::clone(&library);
    blocking(move || {
        let (paths, skipped) = checked_paths(paths);
        let (folders, files): (Vec<String>, Vec<String>) =
            paths.into_iter().partition(|path| Path::new(path).is_dir());
        let clashes = library
            .folder_clashes(&folder_id, &folders)
            .map_err(db_error)?;
        Ok(AddCheck {
            has_subfolders: folders.iter().any(|folder| has_subfolder(folder)),
            folders,
            files,
            skipped,
            clashes: clashes.into_iter().map(LibraryFolderClash::from).collect(),
        })
    })
    .await
}

/// An add of files and folders to a list.
#[derive(Debug, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LibraryAddRequest {
    paths: Vec<PathBuf>,
    /// The list the songs land in. Songs added to a folder also go to the bottom of All media.
    folder_id: String,
    /// The entry below the line the songs land above, or the bottom without it.
    before_entry_id: Option<LibraryId>,
    /// "Keep the subfolders as folders": each folder becomes a folder in the list, as do its
    /// subfolders with audio.
    keep_subfolders: bool,
    /// Each folder becomes a folder in the list, as a drop in the folder tree does, also without
    /// `keep_subfolders`: it then holds the songs of its subfolders too. Off when left out.
    #[serde(default)]
    as_folders: bool,
    /// With `as_folders`: the line between the folders in the list `folder_id` that the folders
    /// land at, also one that merges. Without a line new ones go to the bottom.
    #[serde(default)]
    folder_line: Option<LibraryFolderLine>,
    /// The answer for each folder that [`library_check_add`] said clashes.
    choices: Vec<LibraryPathChoice>,
}

/// Adds the songs of the files and folders of the request, in path order. The add runs on the
/// background pool, and its progress is in the store. A path that can't be read is left out and
/// named in the answer, and the rest is added. A path that the last pick and the last drops don't
/// hold refuses the whole add, and so does an add where no path can be added.
#[tauri::command]
pub async fn library_add(
    library: State<'_, Arc<Library>>,
    picked_paths: State<'_, Arc<PickedPaths>>,
    dropped_files: State<'_, Arc<DroppedFiles>>,
    request: LibraryAddRequest,
) -> Result<AddOutcome, LibraryError> {
    refuse_not_handed_over(&request.paths, &picked_paths, &dropped_files)?;
    let library = Arc::clone(&library);
    blocking(move || {
        let (addable, skipped) = checked_paths(request.paths);
        if addable.is_empty() && !skipped.is_empty() {
            return Err(LibraryError::PathsRefused { paths: skipped });
        }
        let choices: Vec<(String, FolderChoice)> = request
            .choices
            .into_iter()
            .map(|chosen| (spelling(&chosen.path), chosen.choice.into()))
            .collect();
        let paths = addable
            .into_iter()
            .map(|path| {
                let choice = choices
                    .iter()
                    .find(|(chosen, _)| *chosen == path)
                    .map(|(_, choice)| choice.clone());
                PickedPath { path, choice }
            })
            .collect();
        library
            .import(ImportRequest {
                by_module: false,
                target_folder_id: request.folder_id,
                before_entry_id: request.before_entry_id.map(|entry_id| entry_id.0),
                keep_subfolders: request.keep_subfolders,
                as_folders: request.as_folders,
                folder_line: request.folder_line.map(FolderLine::from),
                paths,
            })
            .map_err(import_error)?;
        Ok(AddOutcome { skipped })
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

/// The ids of the entries at the positions `offset` to `offset + count` of the items of the list
/// `folder_id` that [`library_page`] finds for `text` and `only_marked`, in the order of the list.
/// This is how the webview selects a whole range, or all of the list, without having every page.
#[tauri::command]
pub async fn library_entry_ids(
    library: State<'_, Arc<Library>>,
    folder_id: String,
    text: String,
    offset: u32,
    count: u32,
    only_marked: Option<bool>,
) -> Result<Vec<LibraryId>, LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || {
        library
            .entry_ids(
                &folder_id,
                &cut(&text, MAX_SEARCH_CHARS),
                only_marked.unwrap_or(false),
                offset,
                count,
            )
            .map(|entry_ids| entry_ids.into_iter().map(LibraryId).collect())
            .map_err(db_error)
    })
    .await
}

/// Moves the entries of the list `from_folder_id` to the list `to_folder_id`: to a line, where 0
/// is above the first item and the number of items is below the last, as the list was when the
/// webview drew it, or to the bottom without a line. Inside one list this orders it. Out of All
/// media the items are added, since they stay in the library. The entries keep their order among
/// themselves. An id that is not an entry of that list any more is skipped. [`library_undo_songs`]
/// undoes it.
#[tauri::command]
pub async fn library_move(
    library: State<'_, Arc<Library>>,
    from_folder_id: String,
    entry_ids: Vec<LibraryId>,
    to_folder_id: String,
    line: Option<u32>,
) -> Result<(), LibraryError> {
    transfer(
        library,
        from_folder_id,
        entry_ids,
        to_folder_id,
        line,
        Transfer::Move,
    )
    .await
}

/// Moves the entries within their list to a line, as [`library_move`] does, for a press of the keys
/// that move songs. The moves of one `key_row` that come right after each other are one change for
/// [`library_undo_songs`].
#[tauri::command]
pub async fn library_move_by_keys(
    library: State<'_, Arc<Library>>,
    folder_id: String,
    entry_ids: Vec<LibraryId>,
    line: u32,
    key_row: String,
) -> Result<(), LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || {
        library
            .move_by_keys(&folder_id, &raw_ids(entry_ids), i64::from(line), &key_row)
            .map(drop)
            .map_err(db_error)
    })
    .await
}

/// Adds the items of the entries of the list `from_folder_id` to the list `to_folder_id`, at a
/// line or at the bottom as [`library_move`] does, and leaves the entries where they are. A list
/// may then hold an item more than once. [`library_undo_songs`] undoes it.
#[tauri::command]
pub async fn library_add_to(
    library: State<'_, Arc<Library>>,
    from_folder_id: String,
    entry_ids: Vec<LibraryId>,
    to_folder_id: String,
    line: Option<u32>,
) -> Result<(), LibraryError> {
    transfer(
        library,
        from_folder_id,
        entry_ids,
        to_folder_id,
        line,
        Transfer::Add,
    )
    .await
}

async fn transfer(
    library: State<'_, Arc<Library>>,
    from_folder_id: String,
    entry_ids: Vec<LibraryId>,
    to_folder_id: String,
    line: Option<u32>,
    transfer: Transfer,
) -> Result<(), LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || {
        let spot = line.map_or(Spot::Bottom, |line| Spot::Line(i64::from(line)));
        library
            .transfer_entries(
                &from_folder_id,
                &raw_ids(entry_ids),
                &to_folder_id,
                spot,
                transfer,
            )
            .map(drop)
            .map_err(db_error)
    })
    .await
}

/// "Sort all": sorts the whole list at once, which keeps its old order for [`library_undo_sort`].
#[tauri::command]
pub async fn library_sort(
    library: State<'_, Arc<Library>>,
    folder_id: String,
    field: LibrarySortField,
    direction: LibrarySortDirection,
) -> Result<(), LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || {
        library
            .sort(&folder_id, field.into(), direction.into())
            .map_err(db_error)
    })
    .await
}

/// "Shuffle": puts the whole list in a random order at once, which keeps its old order for
/// [`library_undo_sort`].
#[tauri::command]
pub async fn library_shuffle(
    library: State<'_, Arc<Library>>,
    folder_id: String,
) -> Result<(), LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || library.shuffle(&folder_id).map_err(db_error)).await
}

/// What "Copy" puts on the clipboard of each song.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum LibraryCopy {
    Title,
    Artist,
    /// Only the title for a song without an artist.
    ArtistAndTitle,
    FileLocation,
}

/// "Copy": puts one line of text for each of the songs of these entries on the clipboard, in the
/// order of the list. An id that is not an entry of the list is skipped. A song without an artist
/// has no line for [`LibraryCopy::Artist`].
#[tauri::command]
pub async fn library_copy(
    library: State<'_, Arc<Library>>,
    clipboard: State<'_, Arc<dyn TextClipboard>>,
    folder_id: String,
    entry_ids: Vec<LibraryId>,
    what: LibraryCopy,
) -> Result<(), LibraryError> {
    let library = Arc::clone(&library);
    let clipboard = Arc::clone(&clipboard);
    blocking(move || {
        let songs = library
            .items_of_entries(&folder_id, &raw_ids(entry_ids))
            .map_err(db_error)?;
        clipboard
            .write_text(copy_text(&songs, what))
            .map_err(|message| LibraryError::Failed { message })
    })
    .await
}

/// The songs of these entries, for when they are dragged out of the Library: in the order of the
/// list, and a song that is in it twice comes twice. An id that is not an entry of the list is
/// skipped.
#[tauri::command]
pub async fn library_song_ids(
    library: State<'_, Arc<Library>>,
    folder_id: String,
    entry_ids: Vec<LibraryId>,
) -> Result<Vec<String>, LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || {
        library
            .song_ids_of_entries(&folder_id, &raw_ids(entry_ids))
            .map_err(db_error)
    })
    .await
}

/// The text of `what` for each song, one line each, leaving out the songs that have none.
fn copy_text(songs: &[Song], what: LibraryCopy) -> String {
    songs
        .iter()
        .filter_map(|song| {
            let artist = song
                .artist
                .as_deref()
                .filter(|artist| !artist.trim().is_empty());
            match what {
                LibraryCopy::Title => Some(title_of(song)),
                LibraryCopy::Artist => artist.map(str::to_owned),
                LibraryCopy::ArtistAndTitle => Some(match artist {
                    Some(artist) => format!("{artist} - {}", title_of(song)),
                    None => title_of(song),
                }),
                LibraryCopy::FileLocation => Some(song.path.clone()),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// "Undo": puts the list back in the order it had before the last sort or shuffle, if it did not
/// change since.
#[tauri::command]
pub async fn library_undo_sort(
    library: State<'_, Arc<Library>>,
    folder_id: String,
) -> Result<(), LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || library.undo_sort(&folder_id).map_err(db_error)).await
}

/// "Undo" of the last change to what is in a list: songs that were moved, also to another list, or
/// removed from a folder go back to their places, and songs that were added to a folder leave it
/// again. When the folder they were in is gone, this is refused with [`LibraryError::FolderGone`].
#[tauri::command]
pub async fn library_undo_songs(
    library: State<'_, Arc<Library>>,
) -> Result<LibraryUndoneSongs, LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || {
        library
            .undo_songs()
            .map(LibraryUndoneSongs::from)
            .map_err(db_error)
    })
    .await
}

/// "Remove from this folder": takes the entries out of the list. The items stay in the library,
/// except when the list is All media: there this is "Remove from the library". An id that is not
/// an entry any more is skipped. [`library_undo_songs`] undoes a removal from a folder.
#[tauri::command]
pub async fn library_remove(
    library: State<'_, Arc<Library>>,
    folder_id: String,
    entry_ids: Vec<LibraryId>,
) -> Result<(), LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || {
        library
            .remove_entries(&folder_id, &raw_ids(entry_ids))
            .map(drop)
            .map_err(db_error)
    })
    .await
}

/// "Remove from the library": takes the songs of the entries of the list out of every list.
/// Their files stay on disk, and their rows stay, so they come back with their play counts when
/// added again. An id that is not an entry any more is skipped.
#[tauri::command]
pub async fn library_remove_from_library(
    library: State<'_, Arc<Library>>,
    folder_id: String,
    entry_ids: Vec<LibraryId>,
) -> Result<(), LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || {
        library
            .remove_items_from_library(&folder_id, &raw_ids(entry_ids))
            .map_err(db_error)
    })
    .await
}

/// Creates a folder in `parent_id`, or at the top level without it, and answers with its id.
#[tauri::command]
pub async fn library_create_folder(
    library: State<'_, Arc<Library>>,
    parent_id: Option<String>,
    name: String,
) -> Result<String, LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || {
        let name = cut(&name, MAX_FOLDER_NAME_CHARS);
        library
            .create_folder(parent_id.as_deref(), &name)
            .map_err(|err| folder_error(&library, parent_id.as_deref(), &name, err))
    })
    .await
}

/// Renames a folder, and answers with the id of the folder that holds its items now: its own, or
/// that of the folder it merged into.
#[tauri::command]
pub async fn library_rename_folder(
    library: State<'_, Arc<Library>>,
    folder_id: String,
    name: String,
    on_clash: LibraryOnNameClash,
) -> Result<String, LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || {
        let name = cut(&name, MAX_FOLDER_NAME_CHARS);
        library
            .rename_folder(&folder_id, &name, on_clash.into())
            .map_err(|err| {
                let parent_id = library
                    .folder(&folder_id)
                    .ok()
                    .flatten()
                    .and_then(|folder| folder.parent_id);
                folder_error(&library, parent_id.as_deref(), &name, err)
            })
    })
    .await
}

/// Moves a folder into `parent_id`, or to the top level without it, to the `line` there or to the
/// bottom without one, and answers with the id of the folder that holds its items now: its own, or
/// that of the folder it merged into, which goes to the line too. [`library_undo_folders`] undoes
/// it.
#[tauri::command]
pub async fn library_move_folder(
    library: State<'_, Arc<Library>>,
    folder_id: String,
    parent_id: Option<String>,
    line: Option<LibraryFolderLine>,
    on_clash: LibraryOnNameClash,
) -> Result<String, LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || {
        library
            .move_folder(
                &folder_id,
                parent_id.as_deref(),
                line.map(FolderLine::from),
                on_clash.into(),
            )
            .map_err(|err| {
                let name = library
                    .folder(&folder_id)
                    .ok()
                    .flatten()
                    .map(|folder| folder.name);
                folder_error(
                    &library,
                    parent_id.as_deref(),
                    &name.unwrap_or_default(),
                    err,
                )
            })
    })
    .await
}

/// "Sort folders by name" and "Sort subfolders by name": sorts the folders directly in
/// `parent_id`, or at the top level without it, which keeps their old order for
/// [`library_undo_folders`]. The folders deeper in the tree keep their order.
#[tauri::command]
pub async fn library_sort_folders(
    library: State<'_, Arc<Library>>,
    parent_id: Option<String>,
) -> Result<(), LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || library.sort_folders(parent_id.as_deref()).map_err(db_error)).await
}

/// "Undo" of the last sort or move of folders: puts the sorted folders back in the order they had,
/// if that level did not change since, or the moved folder back where it was. A folder that merged
/// splits off again, with its songs and subfolders. Answers with the songs it came back without, if
/// any.
#[tauri::command]
pub async fn library_undo_folders(
    library: State<'_, Arc<Library>>,
) -> Result<Option<LibraryMissingSongs>, LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || {
        let missing = library.undo_folders().map_err(db_error)?;
        Ok(missing.map(LibraryMissingSongs::from))
    })
    .await
}

/// Deletes a folder with its subfolders and all their entries. The items stay in the library and
/// in All media.
#[tauri::command]
pub async fn library_delete_folder(
    library: State<'_, Arc<Library>>,
    folder_id: String,
) -> Result<(), LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || library.delete_folder(&folder_id).map_err(db_error)).await
}

/// Checks the files of these items on the background pool, one check at a time, as the Library
/// window asks for the rows in view. An item whose file can't be opened turns missing, and one
/// whose file is back turns normal, each with the other items of its folder on disk. The lists
/// read again when a check found something. Ids that are not items of the library are skipped.
#[tauri::command]
pub async fn library_check(
    library: State<'_, Arc<Library>>,
    song_ids: Vec<String>,
) -> Result<(), LibraryError> {
    library
        .check_files(&song_ids)
        .map_err(|_| LibraryError::Busy)
}

/// Checks the file of every item of the library on the background pool, as "Check all" at startup
/// does. The Library window asks for it when it shows only the items that can't play, so that a
/// file that went away is among them without its row having been in view. Does nothing while such
/// a check runs.
#[tauri::command]
pub async fn library_check_all(library: State<'_, Arc<Library>>) -> Result<(), LibraryError> {
    let library = Arc::clone(&library);
    blocking(move || library.check_all_files().map_err(|_| LibraryError::Busy)).await
}

/// "Locate file": gives the item of the entry the file the user just picked, and fixes the other
/// missing items that moved along with it. Answers with how many items have a new file. The file
/// must be one of the last pick or the last drops, and an audio file that is not on a network
/// share.
#[tauri::command]
pub async fn library_locate(
    library: State<'_, Arc<Library>>,
    picked_paths: State<'_, Arc<PickedPaths>>,
    dropped_files: State<'_, Arc<DroppedFiles>>,
    folder_id: String,
    entry_id: LibraryId,
    path: PathBuf,
) -> Result<u32, LibraryError> {
    refuse_not_handed_over(std::slice::from_ref(&path), &picked_paths, &dropped_files)?;
    let library = Arc::clone(&library);
    blocking(move || {
        let item = library
            .items_of_entries(&folder_id, &[entry_id.0])
            .map_err(db_error)?
            .pop()
            .ok_or(LibraryError::ListChanged)?;
        library
            .locate(&item.id, &spelling(&path))
            .map(|located| located.fixed as u32)
            .map_err(|err| locate_error(&path, err))
    })
    .await
}

/// Which items "Delete from device" deletes the files of.
#[derive(Debug, Deserialize, Type)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LibraryDeleteItems {
    /// The items of these entries of a list.
    Entries {
        folder_id: String,
        entry_ids: Vec<LibraryId>,
    },
    /// These items, such as the ones an earlier delete could not move to the trash.
    Songs { song_ids: Vec<String> },
}

/// What "Delete from device" did.
#[derive(Debug, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DeleteOutcome {
    /// How many files are deleted. Their items left the library, unless `removal_failed`.
    deleted: u32,
    /// The items whose file stays, each with why. They are still in the library.
    failed: Vec<FailedDelete>,
    /// The files are deleted, but their items could not be taken out of the library: they stay,
    /// and a check marks them missing.
    removal_failed: bool,
}

#[derive(Debug, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct FailedDelete {
    song_id: String,
    title: String,
    reason: DeleteProblem,
}

/// Why the file of an item was not deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum DeleteProblem {
    /// The item is in a deck, or loading into one.
    InDeck,
    /// There is no file to delete any more.
    Gone,
    /// Another program has the file open.
    InUse,
    /// The drive has no trash. Deleting permanently works there.
    NoTrash,
    Failed,
}

/// "Delete from device": deletes the files of the items, to the system's trash or for good, and
/// takes the items whose file is deleted out of the library. An item in one of the decks, or loading
/// into one, keeps its file. Ids that are not items any more are skipped.
#[tauri::command]
pub async fn library_delete_from_device(
    library: State<'_, Arc<Library>>,
    decks: State<'_, Option<Arc<Decks>>>,
    items: LibraryDeleteItems,
    permanently: bool,
) -> Result<DeleteOutcome, LibraryError> {
    let library = Arc::clone(&library);
    let decks = decks.inner().clone();
    blocking(move || {
        let songs = match items {
            LibraryDeleteItems::Entries {
                folder_id,
                entry_ids,
            } => library.items_of_entries(&folder_id, &raw_ids(entry_ids)),
            LibraryDeleteItems::Songs { song_ids } => library.items(&song_ids),
        }
        .map_err(db_error)?;
        let report = delete_files(&library, decks.as_deref(), &songs, permanently, false)
            .map_err(db_error)?;
        let failed = report
            .failed
            .into_iter()
            .map(|(song_id, failure)| FailedDelete {
                title: songs
                    .iter()
                    .find(|song| song.id == song_id)
                    .map(title_of)
                    .unwrap_or_default(),
                song_id,
                reason: failure.into(),
            })
            .collect();
        Ok(DeleteOutcome {
            deleted: report.deleted.len() as u32,
            failed,
            removal_failed: report.removal_failed,
        })
    })
    .await
}

/// Deletes the files of these items, except those in a deck, as [`library_delete_from_device`] says.
pub fn delete_files(
    library: &Library,
    decks: Option<&Decks>,
    songs: &[Song],
    permanently: bool,
    by_module: bool,
) -> Result<DeleteReport, streamline_db::Error> {
    let song_ids: Vec<String> = songs.iter().map(|song| song.id.clone()).collect();
    let in_decks = decks
        .map(|decks| items_in_decks(decks, songs))
        .unwrap_or_default();
    let mode = if permanently {
        DeleteMode::Permanent
    } else {
        DeleteMode::Trash
    };
    library.delete_from_device(&song_ids, mode, &in_decks, by_module)
}

/// The items that are in a deck or on their way into one: by id, or because a deck may have their
/// file, also by another path to it, such as a link or other letter case on a disk that ignores
/// case. It looks at the files after the decks have let go of their locks.
fn items_in_decks(decks: &Decks, songs: &[Song]) -> Vec<String> {
    let deck_songs = decks.songs();
    let paths: Vec<String> = deck_songs.paths.iter().map(|path| spelling(path)).collect();
    let deck_files: Vec<FileIdentity> = deck_songs
        .paths
        .iter()
        .filter_map(|path| FileIdentity::of(path))
        .collect();
    let may_have_file = |song: &Song| {
        !deck_files.is_empty()
            && FileIdentity::of(Path::new(&song.path))
                .is_some_and(|file| deck_files.iter().any(|deck_file| deck_file.may_be(&file)))
    };
    songs
        .iter()
        .filter(|song| {
            deck_songs.song_ids.contains(&song.id)
                || paths.contains(&song.path)
                || may_have_file(song)
        })
        .map(|song| song.id.clone())
        .collect()
}

/// What tells two paths to the same file apart from paths to other files: the file itself, or
/// else the path with its links resolved, which needs no right to read the file.
struct FileIdentity {
    file: Option<Handle>,
    resolved: Option<PathBuf>,
}

impl FileIdentity {
    /// `None` when there is no file at the path.
    fn of(path: &Path) -> Option<Self> {
        let file = Handle::from_path(path).ok();
        let resolved = match std::fs::canonicalize(path) {
            Ok(resolved) => Some(resolved),
            Err(err) if file.is_none() && err.kind() == std::io::ErrorKind::NotFound => {
                return None;
            }
            Err(_) => None,
        };
        Some(Self { file, resolved })
    }

    /// Whether the paths may lead to the same file. When that can't be told, they may.
    fn may_be(&self, other: &Self) -> bool {
        match (&self.file, &other.file, &self.resolved, &other.resolved) {
            (Some(file), Some(other_file), _, _) => file == other_file,
            (_, _, Some(resolved), Some(other_resolved)) => resolved == other_resolved,
            _ => true,
        }
    }
}

/// Checks the file of every item once after the start, when the user turned "Check all media when
/// Streamline starts" on.
pub fn check_at_start(library: &Library, settings: &Settings) {
    let checks = matches!(
        settings.get(SettingKey::LibraryCheckAllMediaAtStart),
        Ok(Some(SettingValue::Bool(true)))
    );
    if checks && library.check_all_files().is_err() {
        tracing::warn!("the check of all media at the start found the background queue full");
    }
}

/// Goes on with the adds that a quit cut off. Call it once after the start, off the thread of the
/// event loop.
pub fn resume_adding(library: &Library) {
    if let Err(err) = library.continue_imports() {
        tracing::warn!(%err, "the adds that a quit cut off did not start again");
    }
}

impl From<LibrarySortField> for SortField {
    fn from(field: LibrarySortField) -> Self {
        match field {
            LibrarySortField::Title => Self::Title,
            LibrarySortField::Artist => Self::Artist,
            LibrarySortField::Album => Self::Album,
            LibrarySortField::Length => Self::Length,
            LibrarySortField::FileName => Self::FileName,
            LibrarySortField::DateAddedToList => Self::DateAddedToList,
            LibrarySortField::DateAddedToLibrary => Self::DateAddedToLibrary,
        }
    }
}

impl From<LibrarySortDirection> for SortDirection {
    fn from(direction: LibrarySortDirection) -> Self {
        match direction {
            LibrarySortDirection::Ascending => Self::Ascending,
            LibrarySortDirection::Descending => Self::Descending,
        }
    }
}

impl From<LibraryOnNameClash> for OnNameClash {
    fn from(on_clash: LibraryOnNameClash) -> Self {
        match on_clash {
            LibraryOnNameClash::Refuse => Self::Refuse,
            LibraryOnNameClash::Merge => Self::Merge,
            LibraryOnNameClash::Number => Self::Number,
        }
    }
}

impl From<LibraryFolderLine> for FolderLine {
    fn from(line: LibraryFolderLine) -> Self {
        Self {
            before_folder_id: line.before_folder_id,
        }
    }
}

impl From<MissingSongs> for LibraryMissingSongs {
    fn from(missing: MissingSongs) -> Self {
        Self {
            folder_name: missing.folder_name,
            count: missing.count as u32,
        }
    }
}

impl From<UndoneSongs> for LibraryUndoneSongs {
    fn from(undone: UndoneSongs) -> Self {
        Self {
            missing: undone.missing as u32,
            left_folder_id: undone.left_folder_id,
        }
    }
}

impl From<GoBackProblem> for LibraryGoBackProblem {
    fn from(problem: GoBackProblem) -> Self {
        match problem {
            GoBackProblem::FolderGone => Self::FolderGone,
            GoBackProblem::ParentGone => Self::ParentGone,
            GoBackProblem::NameTaken => Self::NameTaken,
            GoBackProblem::NotAllThere => Self::NotAllThere,
            GoBackProblem::StillAdding => Self::StillAdding,
        }
    }
}

impl From<LibraryFolderChoice> for FolderChoice {
    fn from(choice: LibraryFolderChoice) -> Self {
        match choice {
            LibraryFolderChoice::Merge => Self::Merge,
            LibraryFolderChoice::Name { name } => Self::Name(cut(&name, MAX_FOLDER_NAME_CHARS)),
        }
    }
}

impl From<FolderClash> for LibraryFolderClash {
    fn from(clash: FolderClash) -> Self {
        Self {
            path: clash.path,
            name: clash.name,
            new_name: clash.new_name,
            can_merge: clash.can_merge,
        }
    }
}

impl From<DeleteFailure> for DeleteProblem {
    fn from(failure: DeleteFailure) -> Self {
        match failure {
            DeleteFailure::InDeck => Self::InDeck,
            DeleteFailure::Gone => Self::Gone,
            DeleteFailure::InUse => Self::InUse,
            DeleteFailure::NoTrash => Self::NoTrash,
            DeleteFailure::Failed => Self::Failed,
        }
    }
}

/// The title of the song, or its file name when its tags have none.
pub fn title_of(song: &Song) -> String {
    song.title
        .clone()
        .unwrap_or_else(|| file_name(Path::new(&song.path)))
}

impl From<Item> for LibraryItem {
    fn from(item: Item) -> Self {
        let song = item.song;
        Self {
            entry_id: LibraryId(item.entry_id),
            title: title_of(&song),
            unplayable: song.is_unplayable(),
            stops_early: song.stops_early(),
            song_id: song.id,
            artist: song.artist,
            album: song.album,
            duration_sec: song.duration_sec,
            path: song.path,
            missing: song.missing,
        }
    }
}

pub fn cut(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn raw_ids(entry_ids: Vec<LibraryId>) -> Vec<i64> {
    entry_ids.into_iter().map(|entry_id| entry_id.0).collect()
}

/// Refuses the paths unless the last pick or the last drops hold each of them.
fn refuse_not_handed_over(
    paths: &[PathBuf],
    picked_paths: &PickedPaths,
    dropped_files: &DroppedFiles,
) -> Result<(), LibraryError> {
    let not_handed_over = refused_with(paths, |path| {
        (!picked_paths.contains(path) && !dropped_files.contains(path))
            .then_some(PathProblem::NotHandedOver)
    });
    if not_handed_over.is_empty() {
        Ok(())
    } else {
        Err(LibraryError::PathsRefused {
            paths: not_handed_over,
        })
    }
}

/// The paths that can be added, in the one spelling the library keeps so a file can't be in there
/// twice, and each path that can't be, with why. A path inside a folder that is added too is left
/// out, so the order they were dropped in makes no difference.
pub fn checked_paths(paths: Vec<PathBuf>) -> (Vec<String>, Vec<RefusedPath>) {
    let mut addable = Vec::new();
    let mut skipped = Vec::new();
    for path in paths {
        match problem_with(&path) {
            Some(reason) => skipped.push(RefusedPath {
                path: path.display().to_string(),
                reason,
            }),
            None => addable.push(spelling(&path)),
        }
    }
    (outermost(addable), skipped)
}

/// Whether the folder holds a folder that an add would look into. An add skips links.
fn has_subfolder(folder: &str) -> bool {
    std::fs::read_dir(folder).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|entry| entry.file_type().is_ok_and(|file_type| file_type.is_dir()))
    })
}

/// The one spelling of a path that the library keeps, so a file can't be in there twice.
pub fn spelling(path: &Path) -> String {
    path.components()
        .collect::<PathBuf>()
        .to_string_lossy()
        .into_owned()
}

fn refused_with(
    paths: &[PathBuf],
    problem_with: impl Fn(&Path) -> Option<PathProblem>,
) -> Vec<RefusedPath> {
    paths
        .iter()
        .filter_map(|path| {
            Some(RefusedPath {
                path: path.display().to_string(),
                reason: problem_with(path)?,
            })
        })
        .collect()
}

/// Why the path can't be added, if it can't. A network path is refused before the disk is
/// asked: opening one would send the user's Windows credentials to its server. Only a file or a
/// folder is opened: opening a pipe waits for a writer, and would hold up a thread for good.
pub fn problem_with(path: &Path) -> Option<PathProblem> {
    if is_network_path(path) {
        return Some(PathProblem::NetworkPath);
    }
    match path.metadata() {
        Ok(metadata) if metadata.is_dir() => {
            path.read_dir().is_err().then_some(PathProblem::Unreadable)
        }
        Ok(metadata) if metadata.is_file() => {
            File::open(path).is_err().then_some(PathProblem::Unreadable)
        }
        Ok(_) => Some(PathProblem::Unreadable),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Some(PathProblem::NotFound),
        Err(_) => Some(PathProblem::Unreadable),
    }
}

fn locate_error(path: &Path, err: LocateError) -> LibraryError {
    let reason = match err {
        LocateError::UnknownItem => return LibraryError::ListChanged,
        LocateError::Database(err) => return db_error(err),
        LocateError::NetworkPath => PathProblem::NetworkPath,
        LocateError::NotAudio => PathProblem::NotAudio,
        LocateError::Unreadable(std::io::ErrorKind::NotFound) => PathProblem::NotFound,
        LocateError::Unreadable(_) => PathProblem::Unreadable,
    };
    LibraryError::PathsRefused {
        paths: vec![RefusedPath {
            path: path.display().to_string(),
            reason,
        }],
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

/// A taken name says which folder has it and which numbered name is free, for the question.
fn folder_error(
    library: &Library,
    parent_id: Option<&str>,
    name: &str,
    err: streamline_db::Error,
) -> LibraryError {
    use streamline_db::Error::{FolderNameOfAllMedia, FolderNameTaken};
    if !matches!(err, FolderNameTaken | FolderNameOfAllMedia) {
        return db_error(err);
    }
    match library.name_clash(parent_id, name) {
        Ok(Some(clash)) => LibraryError::FolderNameTaken {
            name: clash.name,
            new_name: clash.new_name,
            can_merge: clash.can_merge,
        },
        // The folder with that name went meanwhile.
        Ok(None) => LibraryError::ListChanged,
        Err(err) => db_error(err),
    }
}

fn db_error(err: streamline_db::Error) -> LibraryError {
    use streamline_db::Error;
    match err {
        Error::WriterFull => LibraryError::Busy,
        Error::PositionOutOfRange { .. } | Error::NotInLibrary => LibraryError::ListChanged,
        Error::NothingToUndo => LibraryError::NothingToUndo,
        Error::FolderNameEmpty => LibraryError::FolderNameEmpty,
        Error::FolderNotFound => LibraryError::FolderGone,
        Error::FolderIntoItself => LibraryError::FolderIntoItself,
        Error::MergeIntoOuterFolder => LibraryError::MergeIntoOuterFolder,
        Error::FolderCannotGoBack { name, problem } => LibraryError::FolderCannotGoBack {
            name,
            problem: problem.into(),
        },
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
pub(crate) mod tests {
    use std::fs;
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use streamline_core::pool::{BackgroundPool, Lane};
    use streamline_core::store::Store;
    use streamline_db::Writer;
    use streamline_db::folders::ALL_MEDIA;
    use streamline_db::songs::SongAnalysis;
    use streamline_db::{pending_imports, songs};
    use streamline_library::ReadGate;
    use tauri::ipc::{CallbackFn, InvokeBody};
    use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context};
    use tauri::webview::InvokeRequest;
    use tauri::{WebviewWindow, WebviewWindowBuilder};
    use tempfile::TempDir;

    use super::*;
    use crate::decks::tests::Rig as DecksRig;
    use crate::ipc::WEBVIEW_ORIGIN;

    /// Of a song whose file is damaged and stops before its end.
    pub(crate) const OF_A_PART: SongAnalysis = SongAnalysis {
        duration_sec: Some(180.0),
        loudness_lufs: None,
        true_peak_dbtp: None,
        cue_in_ms: 0,
        cue_out_ms: 90_000,
        has_cover_art: false,
        stops_early: true,
    };

    struct TestApp {
        window: WebviewWindow<MockRuntime>,
        library: Arc<Library>,
        writer: Arc<Writer>,
        dropped: Arc<DroppedFiles>,
        picked: Arc<PickedPaths>,
        clipboard: Arc<RecordedClipboard>,
        pool: BackgroundPool,
        decks: Option<DecksRig>,
        dir: TempDir,
    }

    /// The clipboard of the test app: it keeps what is written to it, or refuses it.
    #[derive(Default)]
    struct RecordedClipboard {
        written: std::sync::Mutex<Vec<String>>,
        refuses: std::sync::atomic::AtomicBool,
    }

    impl TextClipboard for RecordedClipboard {
        fn write_text(&self, text: String) -> Result<(), String> {
            if self.refuses.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("no clipboard".to_owned());
            }
            self.written.lock().unwrap().push(text);
            Ok(())
        }
    }

    fn reply_to(window: &WebviewWindow<MockRuntime>, command: &str, args: Value) -> Value {
        let reply = get_ipc_response(
            window,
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

    impl TestApp {
        fn new() -> Self {
            Self::open(tempfile::tempdir().unwrap())
        }

        /// The app as it starts with the database in `dir`.
        fn open(dir: TempDir) -> Self {
            Self::open_with_decks(dir, &[])
        }

        /// The app with these Deck windows, as ids and titles. A song that loads stays on its way
        /// into its deck.
        fn with_decks(deck_windows: &[(&str, &str)]) -> Self {
            Self::open_with_decks(tempfile::tempdir().unwrap(), deck_windows)
        }

        fn open_with_decks(dir: TempDir, deck_windows: &[(&str, &str)]) -> Self {
            let db_path = dir.path().join("streamline.db");
            let pool = BackgroundPool::new();
            let writer = Arc::new(Writer::spawn(streamline_db::open(&db_path).unwrap()));
            let library = Arc::new(Library::new(
                streamline_db::open(&db_path).unwrap(),
                Arc::clone(&writer),
                Arc::new(Store::new(1)),
                pool.clone(),
                Arc::new(ReadGate::new()),
            ));
            library.publish().unwrap();
            let dropped = Arc::new(DroppedFiles::new(Arc::new(Store::new(1))));
            let picked = Arc::new(PickedPaths::default());
            let clipboard = Arc::new(RecordedClipboard::default());
            let decks = (!deck_windows.is_empty()).then(|| {
                let rig = DecksRig::that_keeps_loading(&db_path, Arc::clone(&writer));
                rig.save(deck_windows).unwrap();
                rig
            });
            let app = mock_builder()
                .manage(Arc::clone(&library))
                .manage(decks.as_ref().map(|rig| Arc::clone(&rig.decks)))
                .manage(Arc::clone(&dropped))
                .manage(Arc::clone(&picked))
                .manage(Arc::clone(&clipboard) as Arc<dyn TextClipboard>)
                .invoke_handler(crate::ipc::builder::<MockRuntime>().invoke_handler())
                .build(mock_context(tauri::test::noop_assets()))
                .expect("mock app builds");
            let window = WebviewWindowBuilder::new(&app, "main", Default::default())
                .build()
                .expect("mock webview builds");
            Self {
                window,
                library,
                writer,
                dropped,
                picked,
                clipboard,
                pool,
                decks,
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
            reply_to(&self.window, command, args)
        }

        /// Starts to load the song into a deck, and answers once it is on its way into it. The reply
        /// comes when the deck is done with the load, which it never is while the window stays.
        fn start_loading(&self, song_id: &Value) -> std::thread::JoinHandle<Value> {
            let window = self.window.clone();
            let args = json!({"songId": song_id});
            let reply = std::thread::spawn(move || reply_to(&window, "deck_load", args));
            let deadline = Instant::now() + Duration::from_secs(10);
            let decks = &self.decks.as_ref().expect("an app with decks").decks;
            while !decks.songs().song_ids.iter().any(|id| id == song_id) {
                assert!(Instant::now() < deadline, "{song_id} does not load");
                std::thread::sleep(Duration::from_millis(5));
            }
            reply
        }

        fn page(&self, text: &str, offset: u32) -> Value {
            self.page_of(ALL_MEDIA, text, offset)
        }

        fn page_of(&self, folder_id: &str, text: &str, offset: u32) -> Value {
            self.invoke(
                "library_page",
                json!({"folderId": folder_id, "text": text, "offset": offset}),
            )
        }

        /// The titles of a list, from the top.
        fn titles_of(&self, folder_id: &str) -> Vec<String> {
            titles(&self.page_of(folder_id, "", 0))
                .into_iter()
                .map(str::to_owned)
                .collect()
        }

        fn create_folder(&self, parent_id: Option<&str>, name: &str) -> String {
            let created = self.invoke(
                "library_create_folder",
                json!({"parentId": parent_id, "name": name}),
            );
            created.as_str().expect("a folder id").to_owned()
        }

        /// The folders as "name" or "name in parent".
        fn folder_names(&self) -> Vec<String> {
            let db = streamline_db::open(&self.dir.path().join("streamline.db")).unwrap();
            let folders = streamline_db::folders::list(&db).unwrap();
            let name_of = |id: &str| &folders.iter().find(|folder| folder.id == id).unwrap().name;
            folders
                .iter()
                .map(|folder| match &folder.parent_id {
                    Some(parent_id) => format!("{} in {}", folder.name, name_of(parent_id)),
                    None => folder.name.clone(),
                })
                .collect()
        }

        /// Adds what the user just dropped on the window.
        fn add(&self, paths: &[&Path]) -> Value {
            self.drop_files(paths);
            self.add_without_handing_over(paths)
        }

        fn drop_files(&self, paths: &[&Path]) {
            self.dropped
                .set(paths.iter().map(|path| path.to_path_buf()).collect());
        }

        fn pick(&self, paths: &[&Path]) {
            self.picked
                .set(paths.iter().map(|path| path.to_path_buf()).collect());
        }

        fn add_without_handing_over(&self, paths: &[&Path]) -> Value {
            self.invoke("library_add", add_args(paths, ALL_MEDIA, None))
        }

        /// Waits until the first page of All media is as `condition` wants it, and returns it.
        fn wait_for_page(&self, what: &str, condition: impl Fn(&Value) -> bool) -> Value {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let found = self.page("", 0);
                if condition(&found) {
                    return found;
                }
                assert!(Instant::now() < deadline, "not {what}: {found}");
                std::thread::sleep(Duration::from_millis(10));
            }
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

    /// An add of the paths to a list, without the checkbox and without choices.
    fn add_args(paths: &[&Path], folder_id: &str, before_entry_id: Option<Value>) -> Value {
        json!({"request": {
            "paths": paths,
            "folderId": folder_id,
            "beforeEntryId": before_entry_id,
            "keepSubfolders": false,
            "choices": [],
        }})
    }

    /// What an add says when every path was added.
    fn nothing_skipped() -> Value {
        json!({"skipped": []})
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

        assert_eq!(added, nothing_skipped());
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
        app.drop_files(&[&music.join("b.mp3")]);

        let added = app.invoke(
            "library_add",
            add_args(&[&music.join("b.mp3")], ALL_MEDIA, Some(entry_of_c)),
        );

        assert_eq!(added, nothing_skipped());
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
    fn the_paths_that_can_be_added_are_added_and_each_that_cant_is_named_with_its_reason() {
        let app = TestApp::new();
        let music = app.music(&["Help"]);
        let nowhere = app.dir.path().join("nowhere");
        let also_nowhere = app.dir.path().join("also nowhere");
        let yesterday = app.dir.path().join("Yesterday.mp3");
        fs::write(&yesterday, b"not really audio").unwrap();

        let added = app.add(&[&nowhere, &music, &also_nowhere, &yesterday]);

        assert_eq!(
            added,
            json!({"skipped": [
                {"path": nowhere, "reason": "notFound"},
                {"path": also_nowhere, "reason": "notFound"},
            ]})
        );
        let all = app.wait_for_total(2);
        assert_eq!(titles(&all), ["Help", "Yesterday"]);
    }

    #[test]
    fn an_add_where_no_path_can_be_added_is_refused_with_the_reason_for_each() {
        let app = TestApp::new();
        let nowhere = app.dir.path().join("nowhere");
        let also_nowhere = app.dir.path().join("also nowhere");

        let refused = app.add(&[&nowhere, &also_nowhere]);

        assert_eq!(
            refused,
            json!({"kind": "pathsRefused", "paths": [
                {"path": nowhere, "reason": "notFound"},
                {"path": also_nowhere, "reason": "notFound"},
            ]})
        );
        assert_eq!(app.page("", 0)["total"], 0);
    }

    #[test]
    fn a_path_the_user_never_handed_over_is_refused_without_saying_whether_it_is_there() {
        let app = TestApp::new();
        let music = app.music(&["Help"]);
        let song = music.join("Help.mp3");
        let nowhere = app.dir.path().join("nowhere");

        let refused = app.add_without_handing_over(&[&music, &song, &nowhere, Path::new("")]);

        assert_eq!(
            refused,
            json!({"kind": "pathsRefused", "paths": [
                {"path": music, "reason": "notHandedOver"},
                {"path": song, "reason": "notHandedOver"},
                {"path": nowhere, "reason": "notHandedOver"},
                {"path": "", "reason": "notHandedOver"},
            ]})
        );
        assert_eq!(app.page("", 0)["total"], 0);
    }

    #[test]
    fn one_path_that_was_not_handed_over_refuses_the_whole_add() {
        let app = TestApp::new();
        let music = app.music(&["Help", "Yesterday"]);
        let help = music.join("Help.mp3");
        let yesterday = music.join("Yesterday.mp3");
        app.drop_files(&[&help]);

        let refused = app.add_without_handing_over(&[&help, &yesterday]);

        assert_eq!(
            refused,
            json!({"kind": "pathsRefused", "paths": [{"path": yesterday, "reason": "notHandedOver"}]})
        );
        assert_eq!(app.page("", 0)["total"], 0);
    }

    #[test]
    fn the_paths_a_dialog_returned_are_added() {
        let app = TestApp::new();
        let music = app.music(&["Help"]);
        app.pick(&[&music]);

        let added = app.add_without_handing_over(&[&music]);

        assert_eq!(added, nothing_skipped());
        app.wait_for_total(1);
    }

    #[test]
    fn only_the_last_drops_and_the_last_pick_are_added() {
        let app = TestApp::new();
        let titles = ["Help", "Yesterday", "Imagine", "Hey Jude", "Zebra"];
        let music = app.music(&titles);
        let songs = titles.map(|title| music.join(format!("{title}.mp3")));
        app.drop_files(&[&songs[0]]);
        app.drop_files(&[&songs[1]]);
        app.pick(&[&songs[2]]);
        app.pick(&[&songs[3]]);

        let refused = app.add_without_handing_over(&[&songs[0], &songs[2], &songs[4]]);

        assert_eq!(
            refused,
            json!({"kind": "pathsRefused", "paths": [
                {"path": songs[2], "reason": "notHandedOver"},
                {"path": songs[4], "reason": "notHandedOver"},
            ]})
        );
        assert_eq!(
            app.add_without_handing_over(&[&songs[0], &songs[1], &songs[3]]),
            nothing_skipped()
        );
        app.wait_for_total(3);
    }

    #[cfg(unix)]
    #[test]
    fn a_pipe_is_refused_without_being_opened() {
        let app = TestApp::new();
        let pipe = app.dir.path().join("pipe");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&pipe)
                .status()
                .unwrap()
                .success()
        );
        app.drop_files(&[&pipe]);
        let (sender, receiver) = std::sync::mpsc::channel();

        // Opening a pipe waits for a writer, so a regression would hang here.
        std::thread::spawn(move || {
            let _ = sender.send(app.add_without_handing_over(&[&pipe]));
        });

        let refused = receiver
            .recv_timeout(Duration::from_secs(10))
            .expect("the pipe was opened");
        assert_eq!(refused["paths"][0]["reason"], "unreadable");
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
        assert_eq!(app.add(&[&music]), nothing_skipped());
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

        let (folders, skipped_folders) = checked_paths(vec![music.join(""), music.join(".")]);
        let (songs, skipped_songs) = checked_paths(vec![music.join(".").join("Help.mp3")]);

        assert!(skipped_folders.is_empty() && skipped_songs.is_empty());
        assert_eq!(folders, [music.to_str().unwrap(); 2]);
        assert_eq!(songs, [music.join("Help.mp3").to_str().unwrap()]);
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
        assert_eq!(app.add(&[&music]), nothing_skipped());
        app.wait_for_total(1);
    }

    /// The songs a.mp3, b.mp3 and so on, one for each title, added in path order.
    fn library_of(app: &TestApp, titles: &[&str]) -> Value {
        let music = app.music(titles);
        app.add(&[&music]);
        app.wait_for_total(titles.len() as u32)
    }

    fn entry_ids(page: &Value) -> Vec<Value> {
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["entryId"].clone())
            .collect()
    }

    #[test]
    fn the_webview_gets_the_entry_ids_of_a_range_of_the_list_and_of_a_search() {
        let app = TestApp::new();
        let all = library_of(&app, &["a", "b", "c", "d"]);
        let ids = entry_ids(&all);

        let middle = app.invoke(
            "library_entry_ids",
            json!({"folderId": ALL_MEDIA, "text": "", "offset": 1, "count": 2}),
        );
        let found = app.invoke(
            "library_entry_ids",
            json!({"folderId": ALL_MEDIA, "text": "c.mp", "offset": 0, "count": 100}),
        );
        let everything = app.invoke(
            "library_entry_ids",
            json!({"folderId": ALL_MEDIA, "text": "", "offset": 0, "count": u32::MAX}),
        );

        assert_eq!(middle, json!(ids[1..3]));
        assert_eq!(found, json!(ids[2..3]));
        assert_eq!(everything, json!(ids));
    }

    #[test]
    fn the_webview_gets_only_the_marked_songs_when_it_asks_for_them() {
        let app = TestApp::new();
        let music = app.music(&["a", "b", "c"]);
        app.add(&[&music]);
        let ids = entry_ids(&app.wait_for_total(3));
        let all = app.page("", 0);
        std::fs::remove_file(music.join("b.mp3")).unwrap();
        app.invoke("library_check", json!({"songIds": [song_id_of(&all, "b")]}));
        app.wait_for_page("b missing", |page| {
            missing(page) == pairs(&[("a", false), ("b", true), ("c", false)])
        });

        let page = app.invoke(
            "library_page",
            json!({"folderId": ALL_MEDIA, "text": "", "offset": 0, "onlyMarked": true}),
        );
        let selected = app.invoke(
            "library_entry_ids",
            json!({"folderId": ALL_MEDIA, "text": "", "offset": 0, "count": 10, "onlyMarked": true}),
        );

        assert_eq!(titles(&page), ["b"]);
        assert_eq!(page["total"], 1);
        assert_eq!(selected, json!([ids[1]]));
    }

    #[test]
    fn selected_entries_move_to_a_line_and_keep_their_order_among_themselves() {
        let app = TestApp::new();
        let ids = entry_ids(&library_of(&app, &["a", "b", "c", "d"]));

        let moved = app.invoke(
            "library_move",
            json!({"fromFolderId": ALL_MEDIA, "entryIds": [ids[3], ids[0]], "toFolderId": ALL_MEDIA, "line": 2}),
        );

        assert_eq!(moved, Value::Null);
        let page = app.page("", 0);
        assert_eq!(titles(&page), ["b", "a", "d", "c"]);
        assert_eq!(
            entry_ids(&page),
            [
                ids[1].clone(),
                ids[0].clone(),
                ids[3].clone(),
                ids[2].clone()
            ]
        );
    }

    #[test]
    fn a_move_to_a_line_the_list_no_longer_has_says_that_the_list_changed() {
        let app = TestApp::new();
        let ids = entry_ids(&library_of(&app, &["a", "b"]));

        let refused = app.invoke("library_move", json!({"fromFolderId": ALL_MEDIA, "entryIds": [ids[0]], "toFolderId": ALL_MEDIA, "line": 3}));

        assert_eq!(refused, json!({"kind": "listChanged"}));
        assert_eq!(entry_ids(&app.page("", 0)), ids);
    }

    #[test]
    fn a_sort_orders_the_whole_list_and_undo_brings_the_old_order_back() {
        let app = TestApp::new();
        let ids = entry_ids(&library_of(&app, &["a", "b", "c"]));

        let sorted = app.invoke(
            "library_sort",
            json!({"folderId": ALL_MEDIA, "field": "fileName", "direction": "descending"}),
        );

        assert_eq!(sorted, Value::Null);
        assert_eq!(titles(&app.page("", 0)), ["c", "b", "a"]);
        assert_eq!(
            app.invoke("library_undo_sort", json!({"folderId": ALL_MEDIA})),
            Value::Null
        );
        assert_eq!(entry_ids(&app.page("", 0)), ids);
    }

    #[test]
    fn a_shuffle_keeps_every_entry_and_undo_brings_the_old_order_back() {
        let app = TestApp::new();
        let songs: Vec<String> = (0..10).map(|number| format!("song{number}")).collect();
        let ids = entry_ids(&library_of(
            &app,
            &songs.iter().map(String::as_str).collect::<Vec<_>>(),
        ));

        let shuffled = app.invoke("library_shuffle", json!({"folderId": ALL_MEDIA}));

        assert_eq!(shuffled, Value::Null);
        let sorted = |ids: Vec<Value>| {
            let mut ids: Vec<String> = ids.iter().map(Value::to_string).collect();
            ids.sort();
            ids
        };
        assert_eq!(sorted(entry_ids(&app.page("", 0))), sorted(ids.clone()));
        assert_eq!(
            app.invoke("library_undo_sort", json!({"folderId": ALL_MEDIA})),
            Value::Null
        );
        assert_eq!(entry_ids(&app.page("", 0)), ids);
    }

    #[test]
    fn a_shuffle_of_a_list_that_is_not_there_is_refused() {
        let app = TestApp::new();

        let refused = app.invoke("library_shuffle", json!({"folderId": "nope"}));

        assert_ne!(refused, Value::Null);
    }

    #[test]
    fn every_sort_field_and_direction_is_one_the_webview_can_name() {
        let app = TestApp::new();
        library_of(&app, &["a", "b"]);

        for field in [
            "title",
            "artist",
            "album",
            "length",
            "fileName",
            "dateAddedToList",
            "dateAddedToLibrary",
        ] {
            for direction in ["ascending", "descending"] {
                let sorted = app.invoke(
                    "library_sort",
                    json!({"folderId": ALL_MEDIA, "field": field, "direction": direction}),
                );
                assert_eq!(sorted, Value::Null, "{field} {direction}");
            }
        }
        let refused = app.invoke(
            "library_sort",
            json!({"folderId": ALL_MEDIA, "field": "path", "direction": "ascending"}),
        );
        assert_ne!(refused, Value::Null);
    }

    #[test]
    fn undo_without_a_sort_or_after_another_change_says_there_is_nothing_to_undo() {
        let app = TestApp::new();
        let ids = entry_ids(&library_of(&app, &["a", "b", "c"]));
        let nothing = json!({"kind": "nothingToUndo"});

        assert_eq!(
            app.invoke("library_undo_sort", json!({"folderId": ALL_MEDIA})),
            nothing
        );
        app.invoke(
            "library_sort",
            json!({"folderId": ALL_MEDIA, "field": "fileName", "direction": "descending"}),
        );
        app.invoke("library_move", json!({"fromFolderId": ALL_MEDIA, "entryIds": [ids[0]], "toFolderId": ALL_MEDIA, "line": 0}));

        assert_eq!(
            app.invoke("library_undo_sort", json!({"folderId": ALL_MEDIA})),
            nothing
        );
    }

    fn tagged(path: &str, title: Option<&str>, artist: Option<&str>) -> Song {
        Song {
            id: path.to_owned(),
            path: path.to_owned(),
            file_size: 1,
            file_mtime: 1,
            title: title.map(str::to_owned),
            artist: artist.map(str::to_owned),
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
            analysis_failed_key: None,
            analysis_failed_version: None,
            artwork_key: None,
        }
    }

    #[test]
    fn each_choice_copies_its_own_text_of_one_song() {
        let song = tagged("/music/Queen/song.mp3", Some("Bohemian"), Some("Queen"));

        let copied = |what| copy_text(std::slice::from_ref(&song), what);

        assert_eq!(copied(LibraryCopy::Title), "Bohemian");
        assert_eq!(copied(LibraryCopy::Artist), "Queen");
        assert_eq!(copied(LibraryCopy::ArtistAndTitle), "Queen - Bohemian");
        assert_eq!(copied(LibraryCopy::FileLocation), "/music/Queen/song.mp3");
    }

    #[test]
    fn a_song_without_an_artist_gives_only_its_title_for_artist_and_title() {
        for artist in [None, Some(""), Some("  ")] {
            let song = tagged("/music/song.mp3", Some("Bohemian"), artist);

            let copied = copy_text(&[song], LibraryCopy::ArtistAndTitle);

            assert_eq!(copied, "Bohemian", "{artist:?}");
        }
    }

    #[test]
    fn a_song_without_a_title_goes_by_its_file_name_as_the_list_shows_it() {
        let song = tagged("/music/Queen/song.mp3", None, Some("Queen"));

        let songs = std::slice::from_ref(&song);

        assert_eq!(copy_text(songs, LibraryCopy::Title), "song.mp3");
        assert_eq!(
            copy_text(songs, LibraryCopy::ArtistAndTitle),
            "Queen - song.mp3"
        );
    }

    #[test]
    fn several_songs_give_one_line_each_and_artist_skips_the_songs_without_one() {
        let songs = [
            tagged("/m/a.mp3", Some("A"), Some("Queen")),
            tagged("/m/b.mp3", Some("B"), None),
            tagged("/m/c.mp3", Some("C"), Some("Abba")),
        ];

        assert_eq!(copy_text(&songs, LibraryCopy::Title), "A\nB\nC");
        assert_eq!(copy_text(&songs, LibraryCopy::Artist), "Queen\nAbba");
        assert_eq!(
            copy_text(&songs, LibraryCopy::ArtistAndTitle),
            "Queen - A\nB\nAbba - C"
        );
        assert_eq!(
            copy_text(&songs, LibraryCopy::FileLocation),
            "/m/a.mp3\n/m/b.mp3\n/m/c.mp3"
        );
    }

    #[test]
    fn the_file_location_of_a_missing_file_is_still_its_full_path() {
        let mut song = tagged("/gone/song.mp3", Some("Gone"), None);
        song.missing = true;

        assert_eq!(
            copy_text(&[song], LibraryCopy::FileLocation),
            "/gone/song.mp3"
        );
    }

    #[test]
    fn copying_puts_the_text_of_the_entries_in_the_order_of_the_list_on_the_clipboard() {
        let app = TestApp::new();
        let ids = entry_ids(&library_of(&app, &["a", "b", "c", "d"]));

        let copied = app.invoke(
            "library_copy",
            json!({"folderId": ALL_MEDIA, "entryIds": [ids[3], ids[0], ids[2]], "what": "title"}),
        );

        assert_eq!(copied, Value::Null);
        assert_eq!(*app.clipboard.written.lock().unwrap(), ["a\nc\nd"]);
    }

    #[test]
    fn copying_works_for_entries_on_pages_the_webview_never_loaded() {
        let app = TestApp::new();
        let titles: Vec<String> = (0..PAGE_SIZE + 100)
            .map(|number| format!("s{number:03}"))
            .collect();
        library_of(&app, &titles.iter().map(String::as_str).collect::<Vec<_>>());
        let ids = app.invoke(
            "library_entry_ids",
            json!({"folderId": ALL_MEDIA, "text": "", "offset": 0, "count": 1_000}),
        );
        let ids = ids.as_array().unwrap();

        app.invoke(
            "library_copy",
            json!({"folderId": ALL_MEDIA, "entryIds": [ids[250], ids[3], ids[120]], "what": "title"}),
        );

        assert_eq!(*app.clipboard.written.lock().unwrap(), ["s003\ns120\ns250"]);
    }

    #[test]
    fn copying_takes_the_entries_of_the_list_that_is_named() {
        let app = TestApp::new();
        let all = library_of(&app, &["a", "b", "c"]);
        let pop = app.create_folder(None, "Pop");
        app.invoke(
            "library_add_to",
            json!({"fromFolderId": ALL_MEDIA, "entryIds": [entry_ids(&all)[2], entry_ids(&all)[0]], "toFolderId": pop, "line": null}),
        );
        let in_pop = entry_ids(&app.page_of(&pop, "", 0));

        app.invoke(
            "library_copy",
            json!({"folderId": pop, "entryIds": in_pop, "what": "fileLocation"}),
        );

        let music = app.dir.path().join("music");
        let expected = format!(
            "{}\n{}",
            music.join("a.mp3").display(),
            music.join("c.mp3").display()
        );
        assert_eq!(*app.clipboard.written.lock().unwrap(), [expected]);
    }

    #[test]
    fn dragged_entries_give_their_songs_in_the_order_of_the_list_also_one_that_is_in_it_twice() {
        let app = TestApp::new();
        let all = library_of(&app, &["a", "b", "c"]);
        let pop = app.create_folder(None, "Pop");
        for entries in [entry_ids(&all), vec![entry_ids(&all)[0].clone()]] {
            app.invoke(
                "library_add_to",
                json!({"fromFolderId": ALL_MEDIA, "entryIds": entries, "toFolderId": pop, "line": null}),
            );
        }
        let in_pop = entry_ids(&app.page_of(&pop, "", 0));

        let song_ids = app.invoke(
            "library_song_ids",
            json!({"folderId": pop, "entryIds": [in_pop[3], in_pop[2], in_pop[0], entry_ids(&all)[1]]}),
        );

        assert_eq!(
            song_ids,
            json!([
                song_id_of(&all, "a"),
                song_id_of(&all, "c"),
                song_id_of(&all, "a")
            ])
        );
    }

    #[test]
    fn a_clipboard_that_refuses_the_text_says_the_copy_failed() {
        let app = TestApp::new();
        let ids = entry_ids(&library_of(&app, &["a"]));
        app.clipboard
            .refuses
            .store(true, std::sync::atomic::Ordering::SeqCst);

        let refused = app.invoke(
            "library_copy",
            json!({"folderId": ALL_MEDIA, "entryIds": ids, "what": "title"}),
        );

        assert_eq!(refused["kind"], "failed");
    }

    #[test]
    fn every_choice_of_the_copy_is_one_the_webview_can_name() {
        let app = TestApp::new();
        let ids = entry_ids(&library_of(&app, &["a"]));

        for what in ["title", "artist", "artistAndTitle", "fileLocation"] {
            let copied = app.invoke(
                "library_copy",
                json!({"folderId": ALL_MEDIA, "entryIds": ids, "what": what}),
            );
            assert_eq!(copied, Value::Null, "{what}");
        }
        let refused = app.invoke(
            "library_copy",
            json!({"folderId": ALL_MEDIA, "entryIds": ids, "what": "album"}),
        );
        assert_ne!(refused, Value::Null);
    }

    #[test]
    fn removing_entries_takes_the_songs_out_of_the_library_and_leaves_their_files() {
        let app = TestApp::new();
        let music = app.music(&["a", "b", "c"]);
        app.add(&[&music]);
        let ids = entry_ids(&app.wait_for_total(3));

        let removed = app.invoke(
            "library_remove",
            json!({"folderId": ALL_MEDIA, "entryIds": [ids[0], ids[2], 9_999]}),
        );

        assert_eq!(removed, Value::Null);
        assert_eq!(titles(&app.page("", 0)), ["b"]);
        assert!(music.join("a.mp3").exists() && music.join("c.mp3").exists());
        assert_eq!(app.add(&[&music]), nothing_skipped());
        assert_eq!(app.wait_for_total(3)["total"], 3);
    }

    #[test]
    fn a_full_writer_queue_says_to_try_again_for_every_change_to_the_list() {
        let app = TestApp::new();
        let ids = entry_ids(&library_of(&app, &["a", "b"]));
        app.invoke(
            "library_sort",
            json!({"folderId": ALL_MEDIA, "field": "fileName", "direction": "descending"}),
        );
        let (stalled, full) = {
            let (started, wait_for_start) = std::sync::mpsc::channel::<()>();
            let (sender, receiver) = std::sync::mpsc::channel::<()>();
            let writer = Arc::clone(&app.writer);
            writer
                .write(move |_| {
                    started.send(()).unwrap();
                    let _ = receiver.recv();
                    Ok(())
                })
                .unwrap();
            wait_for_start.recv().unwrap();
            let queued: Vec<_> = std::iter::from_fn(|| writer.write(|_| Ok(())).ok()).collect();
            (sender, queued)
        };
        let busy = json!({"kind": "busy"});

        assert_eq!(
            app.invoke("library_move", json!({"fromFolderId": ALL_MEDIA, "entryIds": [ids[0]], "toFolderId": ALL_MEDIA, "line": 0})),
            busy
        );
        assert_eq!(
            app.invoke(
                "library_sort",
                json!({"folderId": ALL_MEDIA, "field": "title", "direction": "ascending"})
            ),
            busy
        );
        assert_eq!(
            app.invoke("library_shuffle", json!({"folderId": ALL_MEDIA})),
            busy
        );
        assert_eq!(
            app.invoke("library_undo_sort", json!({"folderId": ALL_MEDIA})),
            busy
        );
        assert_eq!(
            app.invoke(
                "library_remove",
                json!({"folderId": ALL_MEDIA, "entryIds": [ids[0]]})
            ),
            busy
        );
        drop((stalled, full));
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
    fn a_folder_is_created_renamed_moved_and_deleted_and_its_items_stay_in_all_media() {
        let app = TestApp::new();
        let ids = entry_ids(&library_of(&app, &["a", "b"]));
        let show = app.create_folder(None, " Show ");
        let jingles = app.create_folder(Some(&show), "Jingles");
        let news = app.create_folder(None, "News");
        app.invoke(
            "library_add_to",
            json!({"fromFolderId": ALL_MEDIA, "entryIds": ids, "toFolderId": jingles, "line": null}),
        );

        let renamed = app.invoke(
            "library_rename_folder",
            json!({"folderId": jingles, "name": "Idents", "onClash": "refuse"}),
        );
        let moved = app.invoke(
            "library_move_folder",
            json!({"folderId": jingles, "parentId": news, "onClash": "refuse"}),
        );

        assert_eq!(renamed, json!(jingles));
        assert_eq!(moved, json!(jingles));
        assert_eq!(app.titles_of(&jingles), ["a", "b"]);
        let folder = app.library.folder(&jingles).unwrap().unwrap();
        assert_eq!(
            (folder.parent_id, folder.name),
            (Some(news.clone()), "Idents".to_owned())
        );
        assert_eq!(app.library.folder(&show).unwrap().unwrap().name, "Show");
        assert_eq!(
            app.invoke("library_delete_folder", json!({"folderId": news})),
            Value::Null
        );
        assert_eq!(app.library.folder(&jingles).unwrap(), None);
        assert_eq!(app.titles_of(ALL_MEDIA), ["a", "b"]);
        assert_eq!(
            app.invoke("library_delete_folder", json!({"folderId": news})),
            json!({"kind": "folderGone"})
        );
    }

    #[test]
    fn a_taken_folder_name_is_refused_with_the_name_there_and_a_free_numbered_name() {
        let app = TestApp::new();
        let show = app.create_folder(None, "Show");
        app.create_folder(None, "Show (1)");
        let live = app.create_folder(Some(&show), "Live");
        app.create_folder(None, "Live");
        let rock = app.create_folder(None, "Rock");

        let created = app.invoke(
            "library_create_folder",
            json!({"parentId": null, "name": "show"}),
        );
        let renamed = app.invoke(
            "library_rename_folder",
            json!({"folderId": rock, "name": "SHOW", "onClash": "refuse"}),
        );
        let moved = app.invoke(
            "library_move_folder",
            json!({"folderId": live, "parentId": null, "onClash": "refuse"}),
        );
        let all_media = app.invoke(
            "library_rename_folder",
            json!({"folderId": rock, "name": "all media", "onClash": "refuse"}),
        );

        let taken = |name: &str, new_name: &str, can_merge: bool| json!({"kind": "folderNameTaken", "name": name, "newName": new_name, "canMerge": can_merge});
        assert_eq!(created, taken("Show", "show (2)", true));
        assert_eq!(renamed, taken("Show", "SHOW (2)", true));
        assert_eq!(moved, taken("Live", "Live (1)", true));
        assert_eq!(all_media, taken("All media", "all media (1)", false));
        let numbered = app.invoke(
            "library_move_folder",
            json!({"folderId": live, "parentId": null, "onClash": "number"}),
        );
        assert_eq!(numbered, json!(live));
        assert_eq!(app.library.folder(&live).unwrap().unwrap().name, "Live (1)");
        let merged = app.invoke(
            "library_rename_folder",
            json!({"folderId": rock, "name": "show", "onClash": "merge"}),
        );
        assert_eq!(merged, json!(show));
        assert_eq!(app.library.folder(&rock).unwrap(), None);
    }

    #[test]
    fn a_folder_change_that_cannot_be_is_refused_with_why() {
        let app = TestApp::new();
        let music = app.create_folder(None, "Music");
        let pop = app.create_folder(Some(&music), "Pop");
        let inner = app.create_folder(Some(&pop), "Music");

        let into_itself = app.invoke(
            "library_move_folder",
            json!({"folderId": music, "parentId": pop, "onClash": "refuse"}),
        );
        let into_outer = app.invoke(
            "library_move_folder",
            json!({"folderId": inner, "parentId": null, "onClash": "merge"}),
        );
        let empty = app.invoke(
            "library_create_folder",
            json!({"parentId": null, "name": "  "}),
        );
        let gone_parent = app.invoke(
            "library_create_folder",
            json!({"parentId": "nope", "name": "New"}),
        );

        assert_eq!(into_itself, json!({"kind": "folderIntoItself"}));
        assert_eq!(into_outer, json!({"kind": "mergeIntoOuterFolder"}));
        assert_eq!(empty, json!({"kind": "folderNameEmpty"}));
        assert_eq!(gone_parent, json!({"kind": "folderGone"}));
    }

    #[test]
    fn a_folder_is_moved_to_a_line_and_the_folders_are_sorted_by_name_and_the_sort_undone() {
        let app = TestApp::new();
        let (zulu, mike, alpha) = (
            app.create_folder(None, "Zulu"),
            app.create_folder(None, "Mike"),
            app.create_folder(None, "Alpha"),
        );
        let names = |app: &TestApp| app.folder_names();

        app.invoke(
            "library_move_folder",
            json!({"folderId": alpha, "parentId": null, "line": {"beforeFolderId": mike}, "onClash": "refuse"}),
        );
        assert_eq!(names(&app), ["Zulu", "Alpha", "Mike"]);
        app.invoke(
            "library_move_folder",
            json!({"folderId": zulu, "parentId": null, "line": {"beforeFolderId": null}, "onClash": "refuse"}),
        );
        assert_eq!(names(&app), ["Alpha", "Mike", "Zulu"]);
        app.invoke(
            "library_move_folder",
            json!({"folderId": zulu, "parentId": null, "line": {"beforeFolderId": alpha}, "onClash": "refuse"}),
        );
        assert_eq!(
            app.invoke("library_sort_folders", json!({"parentId": null})),
            Value::Null
        );
        assert_eq!(names(&app), ["Alpha", "Mike", "Zulu"]);
        assert_eq!(app.invoke("library_undo_folders", json!({})), Value::Null);

        assert_eq!(names(&app), ["Zulu", "Alpha", "Mike"]);
        assert_eq!(
            app.invoke("library_undo_folders", json!({})),
            json!({"kind": "nothingToUndo"})
        );
        assert_eq!(
            app.invoke("library_sort_folders", json!({"parentId": "nope"})),
            json!({"kind": "folderGone"})
        );
    }

    #[test]
    fn a_folder_that_merged_at_a_line_splits_off_again_and_says_why_when_it_cannot() {
        let app = TestApp::new();
        let show = app.create_folder(None, "Show");
        let live = app.create_folder(Some(&show), "Live");
        let there = app.create_folder(None, "Live");
        let undo = || app.invoke("library_undo_folders", json!({}));
        let merge = || {
            app.invoke(
                "library_move_folder",
                json!({
                    "folderId": live,
                    "parentId": null,
                    "line": {"beforeFolderId": show},
                    "onClash": "merge",
                }),
            )
        };

        assert_eq!(merge(), json!(there));
        assert_eq!(app.folder_names(), ["Live", "Show"]);
        assert_eq!(undo(), Value::Null);
        assert_eq!(app.folder_names(), ["Show", "Live in Show", "Live"]);

        assert_eq!(merge(), json!(there));
        app.create_folder(Some(&show), "live");
        assert_eq!(
            undo(),
            json!({"kind": "folderCannotGoBack", "name": "Live", "problem": "nameTaken"})
        );
        assert_eq!(app.folder_names(), ["Live", "Show", "live in Show"]);
    }

    #[test]
    fn a_folder_that_splits_off_says_how_many_songs_it_came_back_without() {
        let app = TestApp::new();
        let music = app.music(&["Help", "Yesterday"]);
        app.add(&[&music]);
        app.wait_for_total(2);
        let ids = entry_ids(&app.page("", 0));
        let old = app.create_folder(None, "Old");
        let live = app.create_folder(Some(&old), "Live");
        let there = app.create_folder(None, "Live");
        app.invoke(
            "library_add_to",
            json!({"fromFolderId": ALL_MEDIA, "entryIds": ids, "toFolderId": live, "line": null}),
        );
        app.invoke(
            "library_move_folder",
            json!({"folderId": live, "parentId": null, "line": null, "onClash": "merge"}),
        );
        assert_eq!(app.titles_of(&there), ["Help", "Yesterday"]);
        app.invoke(
            "library_remove_from_library",
            json!({"folderId": ALL_MEDIA, "entryIds": [ids[0]]}),
        );

        assert_eq!(
            app.invoke("library_undo_folders", json!({})),
            json!({"folderName": "Live", "count": 1})
        );
        assert_eq!(app.titles_of(&live), ["Yesterday"]);
    }

    #[test]
    fn a_folder_dropped_in_the_tree_lands_at_the_line_of_the_request() {
        let app = TestApp::new();
        let music = app.music(&[]);
        let fresh = music.join("Fresh");
        fs::create_dir_all(&fresh).unwrap();
        fs::write(fresh.join("a.mp3"), b"not really audio").unwrap();
        app.create_folder(None, "Pop");
        let rock = app.create_folder(None, "Rock");
        app.drop_files(&[&fresh]);

        let added = app.invoke(
            "library_add",
            json!({"request": {
                "paths": [fresh],
                "folderId": ALL_MEDIA,
                "beforeEntryId": null,
                "keepSubfolders": false,
                "asFolders": true,
                "folderLine": {"beforeFolderId": rock},
                "choices": [],
            }}),
        );

        assert_eq!(added, nothing_skipped());
        app.wait_for_total(1);
        assert_eq!(app.folder_names(), ["Pop", "Fresh", "Rock"]);
    }

    #[test]
    fn a_folder_name_is_cut_to_the_cap() {
        let app = TestApp::new();
        let long = "x".repeat(MAX_FOLDER_NAME_CHARS + 10);

        let folder_id = app.create_folder(None, &long);

        assert_eq!(
            app.library.folder(&folder_id).unwrap().unwrap().name,
            "x".repeat(MAX_FOLDER_NAME_CHARS)
        );
    }

    #[test]
    fn entries_move_or_are_added_to_another_list_at_a_line_or_at_its_bottom() {
        let app = TestApp::new();
        let all = entry_ids(&library_of(&app, &["a", "b", "c"]));
        let show = app.create_folder(None, "Show");
        let news = app.create_folder(None, "News");
        let to = |command: &str, from: &str, ids: Value, target: &str, line: Value| {
            app.invoke(
                command,
                json!({"fromFolderId": from, "entryIds": ids, "toFolderId": target, "line": line}),
            )
        };

        assert_eq!(
            to("library_move", ALL_MEDIA, json!(all), &show, Value::Null),
            Value::Null
        );
        let shown = entry_ids(&app.page_of(&show, "", 0));
        to(
            "library_add_to",
            &show,
            json!([shown[2]]),
            &news,
            Value::Null,
        );
        to("library_add_to", &show, json!([shown[0]]), &news, json!(0));
        to(
            "library_add_to",
            &show,
            json!([shown[0]]),
            &show,
            Value::Null,
        );
        to("library_move", &show, json!([shown[1]]), &news, json!(1));

        assert_eq!(app.titles_of(&show), ["a", "c", "a"]);
        assert_eq!(app.titles_of(&news), ["a", "b", "c"]);
        assert_eq!(app.titles_of(ALL_MEDIA), ["a", "b", "c"]);
        assert_eq!(
            to("library_move", &show, json!([shown[0]]), &news, json!(9)),
            json!({"kind": "listChanged"})
        );
        assert_eq!(
            to(
                "library_move",
                &show,
                json!([shown[0]]),
                "nope",
                Value::Null
            ),
            json!({"kind": "folderGone"})
        );
    }

    #[test]
    fn undo_of_songs_undoes_a_move_an_add_a_removal_and_a_row_of_key_presses() {
        let app = TestApp::new();
        let all = entry_ids(&library_of(&app, &["a", "b", "c"]));
        let (show, news) = (
            app.create_folder(None, "Show"),
            app.create_folder(None, "News"),
        );
        app.invoke(
            "library_add_to",
            json!({"fromFolderId": ALL_MEDIA, "entryIds": all, "toFolderId": show, "line": null}),
        );
        let shown = entry_ids(&app.page_of(&show, "", 0));
        let undo = || app.invoke("library_undo_songs", json!({}));
        let press = |line: u32| {
            app.invoke(
                "library_move_by_keys",
                json!({"folderId": show, "entryIds": [shown[0]], "line": line, "keyRow": "one"}),
            )
        };

        assert_eq!(press(2), Value::Null);
        assert_eq!(press(3), Value::Null);
        assert_eq!(app.titles_of(&show), ["b", "c", "a"]);
        assert_eq!(undo(), json!({"missing": 0, "leftFolderId": null}));
        assert_eq!(entry_ids(&app.page_of(&show, "", 0)), shown);

        for command in ["library_move", "library_add_to"] {
            app.invoke(
                command,
                json!({"fromFolderId": show, "entryIds": [shown[1]], "toFolderId": news, "line": null}),
            );
            assert_eq!(app.titles_of(&news), ["b"]);
            assert_eq!(undo(), json!({"missing": 0, "leftFolderId": news}));
            assert_eq!(app.titles_of(&news), Vec::<String>::new());
            assert_eq!(entry_ids(&app.page_of(&show, "", 0)), shown);
        }

        app.invoke(
            "library_remove",
            json!({"folderId": show, "entryIds": shown}),
        );
        app.invoke(
            "library_remove_from_library",
            json!({"folderId": ALL_MEDIA, "entryIds": [all[1]]}),
        );
        assert_eq!(undo(), json!({"missing": 1, "leftFolderId": null}));
        assert_eq!(app.titles_of(&show), ["a", "c"]);
        assert_eq!(undo(), json!({"kind": "nothingToUndo"}));

        app.invoke(
            "library_move",
            json!({"fromFolderId": show, "entryIds": [shown[0]], "toFolderId": news, "line": null}),
        );
        app.invoke("library_delete_folder", json!({"folderId": show}));
        assert_eq!(undo(), json!({"kind": "folderGone"}));
        assert_eq!(app.titles_of(&news), ["a"]);
    }

    #[test]
    fn removing_from_a_folder_keeps_the_items_and_removing_from_the_library_takes_them_out_of_every_list()
     {
        let app = TestApp::new();
        let all = entry_ids(&library_of(&app, &["a", "b", "c"]));
        let show = app.create_folder(None, "Show");
        app.invoke(
            "library_add_to",
            json!({"fromFolderId": ALL_MEDIA, "entryIds": all, "toFolderId": show, "line": null}),
        );
        let shown = entry_ids(&app.page_of(&show, "", 0));

        app.invoke(
            "library_remove",
            json!({"folderId": show, "entryIds": [shown[0]]}),
        );
        let removed = app.invoke(
            "library_remove_from_library",
            json!({"folderId": show, "entryIds": [shown[1], 9_999]}),
        );

        assert_eq!(removed, Value::Null);
        assert_eq!(app.titles_of(&show), ["c"]);
        assert_eq!(app.titles_of(ALL_MEDIA), ["a", "c"]);
    }

    #[test]
    fn a_folder_is_paged_searched_sorted_and_its_sort_undone() {
        let app = TestApp::new();
        let all = entry_ids(&library_of(&app, &["a", "b", "c"]));
        let show = app.create_folder(None, "Show");
        app.invoke(
            "library_add_to",
            json!({"fromFolderId": ALL_MEDIA, "entryIds": [all[1], all[0]], "toFolderId": show, "line": null}),
        );

        let sorted = app.invoke(
            "library_sort",
            json!({"folderId": show, "field": "fileName", "direction": "descending"}),
        );

        assert_eq!(sorted, Value::Null);
        assert_eq!(app.titles_of(&show), ["b", "a"]);
        assert_eq!(app.page_of(&show, "a.mp", 0)["total"], 1);
        assert_eq!(
            app.invoke(
                "library_entry_ids",
                json!({"folderId": show, "text": "", "offset": 0, "count": 10})
            ),
            json!(entry_ids(&app.page_of(&show, "", 0)))
        );
        assert_eq!(
            app.invoke("library_undo_sort", json!({"folderId": show})),
            Value::Null
        );
        assert_eq!(app.titles_of(&show), ["a", "b"]);
        assert_eq!(app.titles_of(ALL_MEDIA), ["a", "b", "c"]);
    }

    #[test]
    fn the_check_of_an_add_names_its_folders_and_their_clashes() {
        let app = TestApp::new();
        let music = app.music(&["a"]);
        let (pop, rock) = (music.join("Pop"), music.join("Rock"));
        fs::create_dir(&pop).unwrap();
        fs::create_dir_all(rock.join("Live")).unwrap();
        let song = music.join("a.mp3");
        let show = app.create_folder(None, "Show");
        app.create_folder(Some(&show), "pop");
        app.drop_files(&[&rock, &pop, &song]);

        let checked = app.invoke(
            "library_check_add",
            json!({"folderId": show, "paths": [rock, pop, song]}),
        );
        let at_the_top = app.invoke(
            "library_check_add",
            json!({"folderId": ALL_MEDIA, "paths": [pop]}),
        );
        let not_handed_over = app.invoke(
            "library_check_add",
            json!({"folderId": show, "paths": [app.dir.path()]}),
        );

        assert_eq!(
            checked,
            json!({
                "folders": [rock, pop],
                "files": [song],
                "skipped": [],
                "hasSubfolders": true,
                "clashes": [{"path": pop, "name": "pop", "newName": "Pop (1)", "canMerge": true}],
            })
        );
        assert_eq!(
            at_the_top,
            json!({"folders": [pop], "files": [], "skipped": [], "hasSubfolders": false, "clashes": []})
        );
        assert_eq!(
            not_handed_over,
            json!({"kind": "pathsRefused", "paths": [{"path": app.dir.path(), "reason": "notHandedOver"}]})
        );
    }

    #[test]
    fn an_add_into_a_folder_keeps_the_subfolders_as_folders_with_the_choice_for_each_clash() {
        let app = TestApp::new();
        let music = app.music(&[]);
        for path in ["Pop/a.mp3", "Pop/Live/b.mp3", "Rock/c.mp3"] {
            let path = music.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"not really audio").unwrap();
        }
        let show = app.create_folder(None, "Show");
        let show_pop = app.create_folder(Some(&show), "Pop");
        app.create_folder(Some(&show), "Rock");
        let (pop, rock) = (music.join("Pop"), music.join("Rock"));
        app.drop_files(&[&pop, &rock]);

        let added = app.invoke(
            "library_add",
            json!({"request": {
                "paths": [pop, rock],
                "folderId": show,
                "beforeEntryId": null,
                "keepSubfolders": true,
                "choices": [
                    {"path": pop.join(""), "choice": {"kind": "merge"}},
                    {"path": rock, "choice": {"kind": "name", "name": "Rock (1)"}},
                ],
            }}),
        );

        assert_eq!(added, nothing_skipped());
        app.wait_for_total(3);
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.titles_of(&show_pop) != ["a"] {
            assert!(
                Instant::now() < deadline,
                "Pop is {:?}",
                app.titles_of(&show_pop)
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let names: Vec<String> = streamline_db::folders::list(
            &streamline_db::open(&app.dir.path().join("streamline.db")).unwrap(),
        )
        .unwrap()
        .into_iter()
        .map(|folder| folder.name)
        .collect();
        assert_eq!(names, ["Show", "Pop", "Live", "Rock", "Rock (1)"]);
    }

    #[test]
    fn a_folder_dropped_in_the_tree_becomes_one_folder_and_the_choice_for_its_name_counts() {
        let app = TestApp::new();
        let music = app.music(&["loose"]);
        for path in ["Pop/a.mp3", "Pop/Live/b.mp3"] {
            let path = music.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"not really audio").unwrap();
        }
        app.create_folder(None, "Pop");
        let (pop, loose) = (music.join("Pop"), music.join("loose.mp3"));
        app.drop_files(&[&pop, &loose]);

        let added = app.invoke(
            "library_add",
            json!({"request": {
                "paths": [pop, loose],
                "folderId": ALL_MEDIA,
                "beforeEntryId": null,
                "keepSubfolders": false,
                "asFolders": true,
                "choices": [{"path": pop, "choice": {"kind": "name", "name": "Pop (1)"}}],
            }}),
        );

        assert_eq!(added, nothing_skipped());
        app.wait_for_total(3);
        let folders = streamline_db::folders::list(
            &streamline_db::open(&app.dir.path().join("streamline.db")).unwrap(),
        )
        .unwrap();
        let names: Vec<&str> = folders.iter().map(|folder| folder.name.as_str()).collect();
        assert_eq!(names, ["Pop", "Pop (1)"]);
        assert_eq!(app.titles_of(&folders[1].id), ["a", "b"]);
    }

    #[test]
    fn a_dropped_path_inside_another_dropped_folder_is_left_out_whatever_the_order() {
        for (as_folders, keep_subfolders, folders) in [
            (true, false, vec!["Pop"]),
            (true, true, vec!["Pop", "Live in Pop"]),
            (false, true, vec!["Pop", "Live in Pop"]),
        ] {
            for reversed in [false, true] {
                let app = TestApp::new();
                let music = app.music(&[]);
                let (pop, live) = (music.join("Pop"), music.join("Pop").join("Live"));
                fs::create_dir_all(&live).unwrap();
                let (song, live_song) = (pop.join("a.mp3"), live.join("b.mp3"));
                for path in [&song, &live_song] {
                    fs::write(path, b"not really audio").unwrap();
                }
                let mut paths = [&live, &song, &pop, &live_song].map(PathBuf::as_path);
                if reversed {
                    paths.reverse();
                }
                app.drop_files(&paths);

                let added = app.invoke(
                    "library_add",
                    json!({"request": {
                        "paths": paths,
                        "folderId": ALL_MEDIA,
                        "beforeEntryId": null,
                        "keepSubfolders": keep_subfolders,
                        "asFolders": as_folders,
                        "choices": [],
                    }}),
                );

                assert_eq!(added, nothing_skipped());
                app.wait_for_total(2);
                assert_eq!(app.folder_names(), folders, "{as_folders} {reversed}");
                assert_eq!(app.titles_of(ALL_MEDIA), ["a", "b"]);
            }
        }
    }

    #[test]
    fn the_check_of_an_add_asks_nothing_about_a_folder_inside_another_dropped_folder() {
        let app = TestApp::new();
        let pop = app.music(&[]).join("Pop");
        let live = pop.join("Live");
        fs::create_dir_all(&live).unwrap();
        app.create_folder(None, "Live");
        app.drop_files(&[&live, &pop]);

        let checked = app.invoke(
            "library_check_add",
            json!({"folderId": ALL_MEDIA, "paths": [live, pop]}),
        );

        assert_eq!(
            checked,
            json!({"folders": [pop], "files": [], "skipped": [], "hasSubfolders": true, "clashes": []})
        );
    }

    #[test]
    fn the_check_of_an_add_names_the_loose_files_once_and_the_paths_it_cannot_read() {
        let app = TestApp::new();
        let music = app.music(&["loose"]);
        let pop = music.join("Pop");
        let live = pop.join("Live");
        fs::create_dir_all(&live).unwrap();
        let (inside, deeper) = (pop.join("a.mp3"), live.join("b.mp3"));
        fs::write(&inside, b"not really audio").unwrap();
        fs::write(&deeper, b"not really audio").unwrap();
        let loose = music.join("loose.mp3");
        let gone = music.join("gone.mp3");
        let dropped = [&inside, &live, &gone, &pop, &loose, &deeper];
        app.drop_files(&dropped.map(PathBuf::as_path));

        let checked = app.invoke(
            "library_check_add",
            json!({"folderId": ALL_MEDIA, "paths": dropped}),
        );

        assert_eq!(
            checked,
            json!({
                "folders": [pop],
                "files": [loose],
                "skipped": [{"path": gone, "reason": "notFound"}],
                "hasSubfolders": true,
                "clashes": [],
            })
        );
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
            analysis_failed_key: None,
            analysis_failed_version: None,
            artwork_key: None,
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

    #[test]
    fn an_item_shows_that_its_file_cannot_be_played_until_it_is_missing() {
        let app = TestApp::new();
        let all = library_of(&app, &["damaged", "cut off", "new"]);
        let [damaged, cut_off] = ["damaged", "cut off"]
            .map(|title| song_id_of(&all, title).as_str().unwrap().to_owned());
        let mark = |missing: bool| {
            let (damaged, cut_off) = (damaged.clone(), cut_off.clone());
            let written = app.writer.write(move |conn| {
                songs::set_analysis_failed(conn, &damaged)?;
                songs::set_analysis(conn, &cut_off, &OF_A_PART, 1)?;
                songs::set_missing(conn, &damaged, missing)?;
                songs::set_missing(conn, &cut_off, missing).map(drop)
            });
            written.unwrap().blocking_recv().unwrap().unwrap();
            let page = app.page("", 0);
            ["damaged", "cut off", "new"].map(|title| {
                let item = item_of(&page, title);
                ["missing", "unplayable", "stopsEarly"].map(|mark| item[mark].as_bool().unwrap())
            })
        };

        let plays = [false; 3];
        assert_eq!(
            mark(false),
            [[false, true, false], [false, true, true], plays]
        );
        let is_missing = [true, false, false];
        assert_eq!(mark(true), [is_missing, is_missing, plays]);
    }

    /// Whether each item of the page has a file that the last check could open, by title.
    fn missing(page: &Value) -> Vec<(String, bool)> {
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| {
                (
                    item["title"].as_str().unwrap().to_owned(),
                    item["missing"].as_bool().unwrap(),
                )
            })
            .collect()
    }

    fn song_id_of(page: &Value, title: &str) -> Value {
        item_of(page, title)["songId"].clone()
    }

    fn entry_id_of(page: &Value, title: &str) -> Value {
        item_of(page, title)["entryId"].clone()
    }

    fn item_of<'a>(page: &'a Value, title: &str) -> &'a Value {
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["title"] == title)
            .unwrap_or_else(|| panic!("no {title} in {page}"))
    }

    fn pairs(expected: &[(&str, bool)]) -> Vec<(String, bool)> {
        expected
            .iter()
            .map(|(title, missing)| ((*title).to_owned(), *missing))
            .collect()
    }

    #[test]
    fn a_check_of_the_items_in_view_marks_a_gone_file_missing_with_the_others_of_its_folder() {
        let app = TestApp::new();
        let all = library_of(&app, &["a", "b", "c"]);
        let music = app.dir.path().join("music");
        fs::remove_file(music.join("a.mp3")).unwrap();
        fs::remove_file(music.join("b.mp3")).unwrap();

        let checked = app.invoke("library_check", json!({"songIds": [song_id_of(&all, "a")]}));

        assert_eq!(checked, Value::Null);
        let expected = pairs(&[("a", true), ("b", true), ("c", false)]);
        app.wait_for_page("a and b missing", |page| missing(page) == expected);
    }

    #[test]
    fn a_check_that_has_no_place_in_the_background_queue_says_to_try_again() {
        let app = TestApp::new();
        let all = library_of(&app, &["a"]);
        let places: Vec<_> = (0..Lane::Bulk.queue_limit())
            .map(|_| app.pool.reserve(Lane::Bulk).unwrap())
            .collect();

        let refused = app.invoke("library_check", json!({"songIds": [song_id_of(&all, "a")]}));

        assert_eq!(refused, json!({"kind": "busy"}));
        drop(places);
    }

    #[test]
    fn loading_a_song_into_the_deck_checks_its_file() {
        let app = TestApp::with_decks(&[("deck-a", "A")]);
        let all = library_of(&app, &["a", "b"]);
        let music = app.dir.path().join("music");
        fs::remove_file(music.join("a.mp3")).unwrap();
        fs::remove_file(music.join("b.mp3")).unwrap();

        app.start_loading(&song_id_of(&all, "a"));

        let expected = pairs(&[("a", true), ("b", true)]);
        app.wait_for_page("a and b missing", |page| missing(page) == expected);
    }

    #[test]
    fn a_load_whose_deck_goes_away_before_the_song_is_in_it_says_so() {
        let app = TestApp::with_decks(&[("deck-a", "A"), ("deck-b", "B")]);
        let all = library_of(&app, &["a", "b"]);
        let into_a = app.start_loading(&song_id_of(&all, "a"));
        let into_b = app.start_loading(&song_id_of(&all, "b"));
        let decks = app.decks.as_ref().unwrap();

        decks.save(&[("deck-b", "B")]).unwrap();

        assert_eq!(into_a.join().unwrap(), json!({"kind": "deckGone"}));
        assert!(!into_b.is_finished());
        assert_eq!(decks.decks.songs().song_ids, [song_id_of(&all, "b")]);
    }

    fn check_at_start_with(app: &TestApp, checks: bool) {
        let settings = Settings::open(
            Arc::new(Store::new(1)),
            Arc::clone(&app.writer),
            streamline_db::open(&app.dir.path().join("streamline.db")).unwrap(),
        )
        .unwrap();
        settings
            .set(
                SettingKey::LibraryCheckAllMediaAtStart,
                SettingValue::Bool(checks),
            )
            .unwrap();
        check_at_start(&app.library, &settings);
    }

    #[test]
    fn the_start_checks_every_item_when_the_setting_says_so() {
        let app = TestApp::new();
        library_of(&app, &["a", "b"]);
        fs::remove_file(app.dir.path().join("music").join("b.mp3")).unwrap();

        check_at_start_with(&app, true);

        let expected = pairs(&[("a", false), ("b", true)]);
        app.wait_for_page("b missing", |page| missing(page) == expected);
    }

    #[test]
    fn the_start_checks_nothing_by_default() {
        let app = TestApp::new();
        library_of(&app, &["a", "b"]);
        fs::remove_file(app.dir.path().join("music").join("b.mp3")).unwrap();

        check_at_start_with(&app, false);

        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(
            missing(&app.page("", 0)),
            pairs(&[("a", false), ("b", false)])
        );
    }

    /// Moves the music folder to `moved`, as the user would in the file manager.
    fn move_music(app: &TestApp) -> PathBuf {
        let moved = app.dir.path().join("moved");
        fs::rename(app.dir.path().join("music"), &moved).unwrap();
        moved
    }

    #[test]
    fn locating_a_picked_file_fixes_the_item_and_the_others_of_its_folder_and_says_how_many() {
        let app = TestApp::new();
        let all = library_of(&app, &["a", "b"]);
        let moved = move_music(&app);
        let picked = moved.join("a.mp3");
        app.pick(&[&picked]);

        let fixed = app.invoke(
            "library_locate",
            json!({"folderId": ALL_MEDIA, "entryId": entry_id_of(&all, "a"), "path": picked}),
        );

        assert_eq!(fixed, 2);
        let page = app.page("", 0);
        assert_eq!(item_of(&page, "a")["path"], json!(picked));
        assert_eq!(item_of(&page, "b")["path"], json!(moved.join("b.mp3")));
    }

    #[test]
    fn a_located_file_must_be_handed_over_be_there_and_be_audio() {
        let app = TestApp::new();
        let all = library_of(&app, &["a"]);
        let moved = move_music(&app);
        let entry_id = entry_id_of(&all, "a");
        let text = moved.join("notes.txt");
        fs::write(&text, b"notes").unwrap();
        let nowhere = moved.join("nowhere.mp3");
        let locate = |path: &Path| {
            app.invoke(
                "library_locate",
                json!({"folderId": ALL_MEDIA, "entryId": entry_id, "path": path}),
            )
        };
        let refused = |path: &Path, reason: &str| json!({"kind": "pathsRefused", "paths": [{"path": path, "reason": reason}]});

        let not_picked = locate(&moved.join("a.mp3"));
        app.pick(&[&text, &nowhere]);
        let not_audio = locate(&text);
        let not_there = locate(&nowhere);

        assert_eq!(not_picked, refused(&moved.join("a.mp3"), "notHandedOver"));
        assert_eq!(not_audio, refused(&text, "notAudio"));
        assert_eq!(not_there, refused(&nowhere, "notFound"));
        assert_eq!(
            item_of(&app.page("", 0), "a")["path"],
            json!(app.dir.path().join("music").join("a.mp3"))
        );
    }

    #[test]
    fn locating_an_entry_that_is_not_there_any_more_says_that_the_list_changed() {
        let app = TestApp::new();
        let all = library_of(&app, &["a"]);
        let picked = move_music(&app).join("a.mp3");
        app.pick(&[&picked]);
        let entry_id = entry_id_of(&all, "a");
        app.invoke(
            "library_remove",
            json!({"folderId": ALL_MEDIA, "entryIds": [entry_id]}),
        );

        let refused = app.invoke(
            "library_locate",
            json!({"folderId": ALL_MEDIA, "entryId": entry_id, "path": picked}),
        );

        assert_eq!(refused, json!({"kind": "listChanged"}));
    }

    #[test]
    fn deleting_takes_the_files_and_their_items_away_and_names_each_file_that_stays_with_why() {
        let app = TestApp::new();
        let all = library_of(&app, &["a", "b", "c"]);
        let music = app.dir.path().join("music");
        fs::remove_file(music.join("b.mp3")).unwrap();

        let outcome = app.invoke(
            "library_delete_from_device",
            json!({
                "items": {
                    "kind": "entries",
                    "folderId": ALL_MEDIA,
                    "entryIds": [entry_id_of(&all, "a"), entry_id_of(&all, "b")]
                },
                "permanently": true
            }),
        );

        assert_eq!(
            outcome,
            json!({
                "deleted": 1,
                "failed": [{"songId": song_id_of(&all, "b"), "title": "b", "reason": "gone"}],
                "removalFailed": false
            })
        );
        assert!(!music.join("a.mp3").exists());
        assert!(music.join("c.mp3").exists());
        assert_eq!(app.titles_of(ALL_MEDIA), ["b", "c"]);
    }

    #[test]
    fn the_items_that_an_earlier_delete_named_are_deleted_by_their_ids() {
        let app = TestApp::new();
        let all = library_of(&app, &["a", "b"]);
        let music = app.dir.path().join("music");

        let outcome = app.invoke(
            "library_delete_from_device",
            json!({
                "items": {"kind": "songs", "songIds": [song_id_of(&all, "b"), "nope"]},
                "permanently": true
            }),
        );

        assert_eq!(
            outcome,
            json!({"deleted": 1, "failed": [], "removalFailed": false})
        );
        assert!(!music.join("b.mp3").exists());
        assert_eq!(app.titles_of(ALL_MEDIA), ["a"]);
    }

    #[test]
    fn an_item_in_the_deck_or_loading_into_it_is_refused_and_its_file_stays() {
        let app = TestApp::with_decks(&[("deck-a", "A")]);
        let all = library_of(&app, &["a", "b"]);
        app.start_loading(&song_id_of(&all, "a"));

        let outcome = app.invoke(
            "library_delete_from_device",
            json!({
                "items": {"kind": "entries", "folderId": ALL_MEDIA, "entryIds": [entry_id_of(&all, "a")]},
                "permanently": true
            }),
        );

        assert_eq!(
            outcome["failed"],
            json!([{"songId": song_id_of(&all, "a"), "title": "a", "reason": "inDeck"}])
        );
        assert!(app.dir.path().join("music").join("a.mp3").exists());
        assert_eq!(app.titles_of(ALL_MEDIA), ["a", "b"]);
    }

    #[test]
    fn a_song_dropped_on_a_deck_is_on_its_way_into_it() {
        let app = TestApp::with_decks(&[("deck-a", "A")]);
        let song_id = song_id_of(&library_of(&app, &["a"]), "a");
        let drop_on = |deck_id: &str, song_id: &Value| {
            app.invoke(
                "deck_load_song",
                json!({"deckId": deck_id, "songId": song_id, "playNow": false}),
            )
        };

        assert_eq!(drop_on("deck-a", &json!("nope"))["kind"], "unknownSong");
        assert_eq!(drop_on("deck-b", &song_id)["kind"], "noDeck");
        assert_eq!(drop_on("deck-a", &song_id), Value::Null);

        let decks = &app.decks.as_ref().unwrap().decks;
        assert_eq!(json!(decks.songs().song_ids), json!([song_id]));
    }

    #[test]
    fn an_item_in_any_of_the_decks_is_refused_and_the_others_are_deleted() {
        let app = TestApp::with_decks(&[("deck-a", "A"), ("deck-b", "B")]);
        let all = library_of(&app, &["a", "b", "c"]);
        let music = app.dir.path().join("music");
        app.start_loading(&song_id_of(&all, "a"));
        let dropped = music.join("b.mp3");
        app.drop_files(&[&dropped]);
        app.invoke(
            "deck_load_file",
            json!({"deckId": "deck-b", "path": dropped, "playNow": false}),
        );

        let outcome = app.invoke(
            "library_delete_from_device",
            json!({
                "items": {"kind": "songs", "songIds": [
                    song_id_of(&all, "a"),
                    song_id_of(&all, "b"),
                    song_id_of(&all, "c"),
                ]},
                "permanently": true
            }),
        );

        assert_eq!(
            outcome,
            json!({
                "deleted": 1,
                "failed": [
                    {"songId": song_id_of(&all, "a"), "title": "a", "reason": "inDeck"},
                    {"songId": song_id_of(&all, "b"), "title": "b", "reason": "inDeck"},
                ],
                "removalFailed": false
            })
        );
        assert!(music.join("a.mp3").exists());
        assert!(music.join("b.mp3").exists());
        assert!(!music.join("c.mp3").exists());
        assert_eq!(app.titles_of(ALL_MEDIA), ["a", "b"]);
    }

    #[test]
    fn a_file_dropped_on_the_deck_and_added_afterwards_is_refused_and_its_file_stays() {
        let app = TestApp::with_decks(&[("deck-a", "A")]);
        let music = app.music(&["a", "b"]);
        let dropped = music.join("a.mp3");
        app.drop_files(&[&dropped]);
        app.invoke(
            "deck_load_file",
            json!({"deckId": "deck-a", "path": dropped, "playNow": false}),
        );
        app.add(&[&music]);
        let all = app.wait_for_total(2);

        let outcome = app.invoke(
            "library_delete_from_device",
            json!({
                "items": {"kind": "entries", "folderId": ALL_MEDIA, "entryIds": [entry_id_of(&all, "a")]},
                "permanently": true
            }),
        );

        assert_eq!(
            outcome["failed"],
            json!([{"songId": song_id_of(&all, "a"), "title": "a", "reason": "inDeck"}])
        );
        assert!(dropped.exists());
        assert_eq!(app.titles_of(ALL_MEDIA), ["a", "b"]);
    }

    /// Loads the song with this title into the deck through a linked folder, as the user drops it.
    #[cfg(unix)]
    fn load_through_a_link(app: &TestApp, title: &str) {
        let links = app.dir.path().join("links");
        fs::create_dir(&links).unwrap();
        std::os::unix::fs::symlink(app.dir.path().join("music"), links.join("music")).unwrap();
        let dropped = links.join("music").join(format!("{title}.mp3"));
        app.drop_files(&[&dropped]);
        app.invoke(
            "deck_load_file",
            json!({"deckId": "deck-a", "path": dropped, "playNow": false}),
        );
    }

    fn delete_permanently(app: &TestApp, all: &Value, title: &str) -> Value {
        app.invoke(
            "library_delete_from_device",
            json!({
                "items": {"kind": "entries", "folderId": ALL_MEDIA, "entryIds": [entry_id_of(all, title)]},
                "permanently": true
            }),
        )
    }

    #[cfg(unix)]
    #[test]
    fn a_file_on_the_deck_by_another_path_to_it_is_refused_and_stays() {
        let app = TestApp::with_decks(&[("deck-a", "A")]);
        let all = library_of(&app, &["a", "b"]);
        load_through_a_link(&app, "a");

        let outcome = delete_permanently(&app, &all, "a");

        assert_eq!(
            outcome["failed"],
            json!([{"songId": song_id_of(&all, "a"), "title": "a", "reason": "inDeck"}])
        );
        assert!(app.dir.path().join("music").join("a.mp3").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_file_on_the_deck_that_can_not_be_read_any_more_is_refused_and_stays() {
        use std::os::unix::fs::PermissionsExt;
        let app = TestApp::with_decks(&[("deck-a", "A")]);
        let all = library_of(&app, &["a", "b"]);
        load_through_a_link(&app, "a");
        let file = app.dir.path().join("music").join("a.mp3");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
        if File::open(&file).is_ok() {
            // Root reads the file anyway.
            return;
        }

        let outcome = delete_permanently(&app, &all, "a");

        assert_eq!(
            outcome["failed"],
            json!([{"songId": song_id_of(&all, "a"), "title": "a", "reason": "inDeck"}])
        );
        assert!(file.exists());
    }
}
