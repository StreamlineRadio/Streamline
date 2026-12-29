use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use streamline_core::media_protocol::{ART_SIZES, ArtFormat, art_path, is_song_id, peaks_path};
use tempfile::NamedTempFile;

use crate::peaks::PEAK_LEVELS;
use crate::seek_points::seek_points_path;

/// A file has a name like this until all of it is written.
const TEMPORARY_PREFIX: &str = ".writing-";
const TEMPORARY_SUFFIX: &str = ".tmp";

/// What a file of a song in the cache holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheFile {
    Peaks,
    /// Only for an MP3.
    SeekPoints,
    /// Only for a song with a cover.
    CoverArt,
}

/// Every file that the cache can have of a song, each in a folder of its own, with the names that it
/// can have there. The cache has it under one of them. Empty for a song id that isn't one (such as
/// `../x`).
pub fn cache_files(cache_dir: &Path, song_id: &str) -> Vec<(CacheFile, Vec<PathBuf>)> {
    if !is_song_id(song_id) {
        return Vec::new();
    }
    let peaks = (0..PEAK_LEVELS).map(|level| {
        let path = peaks_path(cache_dir, song_id, level as u8);
        (CacheFile::Peaks, vec![path])
    });
    let seek_points =
        seek_points_path(cache_dir, song_id).map(|path| (CacheFile::SeekPoints, vec![path]));
    let cover_art = ART_SIZES.map(|size| {
        let paths = ArtFormat::ALL.map(|format| art_path(cache_dir, song_id, size, format));
        (CacheFile::CoverArt, paths.into())
    });
    peaks.chain(seek_points).chain(cover_art).collect()
}

/// Whether a file of the cache with this name was never finished.
pub fn is_unfinished_cache_file(name: &str) -> bool {
    name.starts_with(TEMPORARY_PREFIX) && name.ends_with(TEMPORARY_SUFFIX)
}

/// Writes a file of the cache. It is complete or absent, also after a crash or on a full disk: a
/// reader never sees half of it.
pub(crate) fn write_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let directory = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(directory)?;
    let mut file = unfinished_file(directory)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    // `persist` can't replace a file on Windows that is being served, and `rename` can.
    let temporary = file.into_temp_path().keep().map_err(|err| err.error)?;
    fs::rename(&temporary, path).inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })
}

fn unfinished_file(directory: &Path) -> io::Result<NamedTempFile> {
    tempfile::Builder::new()
        .prefix(TEMPORARY_PREFIX)
        .suffix(TEMPORARY_SUFFIX)
        .tempfile_in(directory)
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::Read;

    use super::*;

    #[test]
    fn a_file_that_is_being_served_can_be_replaced() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("art/64/song.jpg");
        write_file(&path, b"before").unwrap();
        let mut served = File::open(&path).unwrap();

        write_file(&path, b"after").unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"after");
        let mut read = Vec::new();
        served.read_to_end(&mut read).unwrap();
        assert_eq!(read, b"before");
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn a_write_that_fails_leaves_nothing_behind() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("song.jpg");
        fs::create_dir_all(path.join("in the way")).unwrap();

        assert!(write_file(&path, b"after").is_err());

        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_file_that_was_never_finished_is_known_by_its_name() {
        let directory = tempfile::tempdir().unwrap();
        let file = unfinished_file(directory.path()).unwrap();

        let name = file.path().file_name().unwrap().to_str().unwrap();

        assert!(is_unfinished_cache_file(name), "{name}");
        assert!(!is_unfinished_cache_file("song.jpg"));
        assert!(!is_unfinished_cache_file(".tmp"));
    }

    #[test]
    fn a_song_has_no_files_outside_the_cache() {
        let cache = Path::new("cache");
        let song_id = "d2cb26a4358f79c069d3542f5dfec22b";

        let files = cache_files(cache, song_id);

        assert_eq!(files.len(), 6);
        for (_, paths) in files {
            for path in &paths {
                assert!(path.starts_with(cache));
                assert_eq!(path.file_stem().unwrap(), song_id);
                assert_eq!(path.parent(), paths[0].parent());
            }
        }
        assert!(cache_files(cache, "../d2cb26a4358f79c069d3542f5dfec").is_empty());
    }
}
