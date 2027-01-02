//! The logic of a small plugin that works with files. Each time that it starts it writes the songs in the
//! music folder of the user to a file in their documents, and says so in a message.

use std::fs::{self, DirEntry};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use streamline_sdk::messages::{self, Kind};
use streamline_sdk::{Module, folders, log, text, timers};

const WRITE_LIST: u32 = 1;

const SONGS: [&str; 7] = ["mp3", "aac", "m4a", "flac", "ogg", "opus", "wav"];

struct SongList;

impl Module for SongList {
    fn start() -> Self {
        // A plugin has to start within 30 seconds, and a slow disk can take longer than that.
        timers::once(WRITE_LIST, Duration::from_millis(10)).expect("it is the only one");
        SongList
    }

    fn timer_rang(&mut self, _timer: u32) {
        let (kind, message) = match write_list() {
            Ok((count, list)) => {
                let written = text("written", &[("count", &count), ("file", &list.display())]);
                (Kind::Success, written)
            }
            Err(message) => (Kind::Error, message),
        };
        // It is only nice to know, so nothing happens when the app doesn't show it.
        let _ = messages::show(kind, &message);
    }
}

/// How many songs there are, and the file that they are in now. Or else a text for the user.
fn write_list() -> Result<(usize, PathBuf), String> {
    let music = folders::music().ok_or_else(|| text("noMusic", &[]))?;
    let documents = folders::documents().ok_or_else(|| text("noDocuments", &[]))?;
    let list = documents.join("Streamline songs.txt");
    let mut songs = String::new();
    let written = add_songs(&music, false, &mut songs).and_then(|()| {
        // The old list stays whole until all of the new one is there.
        let new = documents.join("Streamline songs.new");
        fs::write(&new, &songs)?;
        fs::rename(&new, &list)
    });
    match written {
        Ok(()) => Ok((songs.lines().count(), list)),
        Err(error) => Err(text("failed", &[("reason", &error)])),
    }
}

/// Adds the songs in this folder and in those in it, one on each line. It goes into a link to a folder
/// too, because music is often on another disk. In there it doesn't follow a second one, because links
/// can go round in a circle.
fn add_songs(folder: &Path, is_behind_a_link: bool, songs: &mut String) -> io::Result<()> {
    let mut entries = fs::read_dir(folder)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let is_link = entry.file_type()?.is_symlink();
        if path.is_dir() {
            if is_link && is_behind_a_link {
                continue;
            }
            if let Err(error) = add_songs(&path, is_link || is_behind_a_link, songs) {
                log::warn(format_args!("{} is left out: {error}", path.display()));
            }
        } else if is_song(&path) {
            songs.push_str(&format!("{}\n", path.display()));
        }
    }
    Ok(())
}

fn is_song(path: &Path) -> bool {
    let extension = path.extension().unwrap_or_default();
    SONGS
        .iter()
        .any(|song| extension.eq_ignore_ascii_case(song))
}

streamline_sdk::module!(SongList);
