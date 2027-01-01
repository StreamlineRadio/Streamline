//! Keeps the cache and the library in step. Files of songs that are not in the library are deleted,
//! and so are the unfinished files that a crash left. A song whose files are gone forgets them, so it
//! gets another analysis.
//!
//! Only a regular file with the name and the place of a file of the cache is deleted. Anything else
//! stays, and no link inside the cache is followed.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, ReadDir};
use std::io;
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError, RwLock, RwLockWriteGuard};

use streamline_core::media_protocol::is_song_id;
use streamline_core::pool::CancelToken;
use streamline_db::songs::{self, CachedParts};
use streamline_db::{Connection, Error, Writer};
use streamline_media::{CacheFile, cache_files, is_unfinished_cache_file};

use crate::analyzer::write_committed;

/// Songs per write. The analysis can't store anything while the files of a batch go.
const BATCH: usize = 50;

pub(crate) struct CacheSweep<'a> {
    pub reader: &'a Mutex<Connection>,
    pub writer: &'a Writer,
    pub cache_dir: &'a Path,
    /// While this is written, the analysis stores no files.
    pub cache_lock: &'a RwLock<()>,
    pub cancel: &'a CancelToken,
}

/// What a sweep did.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Swept {
    /// Files that are deleted.
    pub deleted: usize,
    /// Files that can't be deleted now. The next sweep tries them again.
    pub failed: usize,
    /// Songs of the library that lost their files, so they need an analysis.
    pub forgotten: usize,
}

/// The songs of the library, by their id as a number: 100,000 of them take a few MB.
type LibrarySongs = HashMap<u128, CachedParts>;

impl CacheSweep<'_> {
    pub(crate) fn run(&self) -> Result<Swept, Error> {
        let mut library = self.library()?;
        let mut swept = Swept::default();
        // Every song has its files in the same folders.
        for (kind, samples) in cache_files(self.cache_dir, &song_id_of(0)) {
            if self.cancel.is_cancelled() {
                break;
            }
            if let Err(err) = self.sweep_folder(kind, &samples, &mut library, &mut swept)? {
                let folder = samples[0].parent();
                tracing::warn!(%err, ?folder, "cannot look through the cache");
            }
        }
        Ok(swept)
    }

    fn library(&self) -> Result<LibrarySongs, Error> {
        let mut library = LibrarySongs::new();
        let reader = self.reader.lock().unwrap_or_else(PoisonError::into_inner);
        songs::for_each_cached(&reader, |song_id, parts| {
            library.extend(song_number(&song_id).map(|number| (number, parts)));
        })?;
        Ok(library)
    }

    /// Goes through the folder that the `samples` are in: the names that a song's file can have
    /// there. The inner error is one of the folder, and then no song forgets its files.
    fn sweep_folder(
        &self,
        kind: CacheFile,
        samples: &[PathBuf],
        library: &mut LibrarySongs,
        swept: &mut Swept,
    ) -> Result<io::Result<()>, Error> {
        let mut without_file: HashSet<u128> = library
            .iter()
            .filter(|(_, parts)| match kind {
                CacheFile::Peaks => parts.peaks,
                CacheFile::CoverArt => parts.cover_art,
                // The library doesn't know which songs have them.
                CacheFile::SeekPoints => false,
            })
            .map(|(number, _)| *number)
            .collect();
        let entries = match self.list(&samples[0]) {
            Ok(entries) => entries,
            Err(err) => return Ok(Err(err)),
        };
        let mut gone = Vec::new();
        for entry in entries.into_iter().flatten() {
            if self.cancel.is_cancelled() {
                return Ok(Ok(()));
            }
            let path = match entry.and_then(|entry| Ok((entry.file_type()?, entry.path()))) {
                Ok((file_type, path)) if file_type.is_file() => path,
                Ok(_) => continue,
                Err(err) => return Ok(Err(err)),
            };
            if path
                .file_name()
                .and_then(OsStr::to_str)
                .is_some_and(is_unfinished_cache_file)
            {
                // The analysis has its own files finished by the time that this has the lock.
                let _cache_lock = self.lock_cache();
                self.delete(&path, swept);
                continue;
            }
            let has_extension_of = |sample: &PathBuf| sample.extension() == path.extension();
            if !samples.iter().any(has_extension_of) {
                continue;
            }
            let song_id = path.file_stem().and_then(OsStr::to_str);
            let Some(number) = song_id.and_then(song_number) else {
                continue;
            };
            without_file.remove(&number);
            if !library.contains_key(&number) {
                gone.push(number);
            }
            if gone.len() == BATCH {
                self.delete_gone(&mem::take(&mut gone), swept)?;
            }
        }
        self.delete_gone(&gone, swept)?;
        self.forget(kind, &without_file, library, swept)?;
        Ok(Ok(()))
    }

    /// The entries of the folder that a file of the cache is in, or `None` when it isn't there.
    fn list(&self, file: &Path) -> io::Result<Option<ReadDir>> {
        self.check_folders(file)?.map(fs::read_dir).transpose()
    }

    /// The folder that a file of the cache is in, or `None` when it isn't there. Fails when it, or a
    /// folder of the cache that it is in, is a link.
    fn check_folders<'file>(&self, file: &'file Path) -> io::Result<Option<&'file Path>> {
        for folder in file
            .ancestors()
            .skip(1)
            .take_while(|folder| *folder != self.cache_dir)
        {
            match fs::symlink_metadata(folder) {
                Ok(metadata) if metadata.is_dir() => {}
                Ok(_) => return Err(io::Error::other("a link or a file in place of a folder")),
                Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(err) => return Err(err),
            }
        }
        Ok(file.parent())
    }

    /// Deletes a file of the cache. A link, or a folder with the name of one, stays.
    fn delete(&self, path: &Path, swept: &mut Swept) {
        if !matches!(self.check_folders(path), Ok(Some(_))) {
            return;
        }
        let deleted = match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_file() => fs::remove_file(path),
            Ok(_) => return,
            Err(err) => Err(err),
        };
        match deleted {
            Ok(()) => swept.deleted += 1,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(_) => swept.failed += 1,
        }
    }

    /// Deletes the files of the songs that are not in the library. A song can have come back since
    /// the library was read, so the writer looks again, and makes those that didn't forget their
    /// files first: whoever comes back from then on gets another analysis. That one can't store
    /// its files before these are gone.
    fn delete_gone(&self, numbers: &[u128], swept: &mut Swept) -> Result<(), Error> {
        if numbers.is_empty() {
            return Ok(());
        }
        let song_ids: Vec<String> = numbers.iter().copied().map(song_id_of).collect();
        let _cache_lock = self.lock_cache();
        let gone = write_committed(self.writer, self.cancel, move |conn| {
            let mut gone = Vec::with_capacity(song_ids.len());
            for song_id in &song_ids {
                if !songs::is_in_library(conn, song_id)? {
                    songs::forget_cached(conn, song_id)?;
                    gone.push(song_id.clone());
                }
            }
            Ok(gone)
        })?;
        for song_id in gone.unwrap_or_default() {
            for (_, paths) in cache_files(self.cache_dir, &song_id) {
                for path in paths {
                    self.delete(&path, swept);
                }
            }
        }
        Ok(())
    }

    /// Makes the songs whose file is not in the cache forget all their files. The analysis can have
    /// stored a file since the folder was read, so this looks again.
    fn forget(
        &self,
        kind: CacheFile,
        numbers: &HashSet<u128>,
        library: &mut LibrarySongs,
        swept: &mut Swept,
    ) -> Result<(), Error> {
        let numbers: Vec<u128> = numbers.iter().copied().collect();
        for batch in numbers.chunks(BATCH) {
            let _cache_lock = self.lock_cache();
            let without_file: Vec<u128> = batch
                .iter()
                .copied()
                .filter(|number| {
                    cache_files(self.cache_dir, &song_id_of(*number))
                        .iter()
                        .any(|(of, paths)| *of == kind && paths.iter().all(|path| is_absent(path)))
                })
                .collect();
            if without_file.is_empty() {
                continue;
            }
            let song_ids: Vec<String> = without_file.iter().copied().map(song_id_of).collect();
            write_committed(self.writer, self.cancel, move |conn| {
                song_ids
                    .iter()
                    .try_for_each(|song_id| songs::forget_cached(conn, song_id))
            })?;
            swept.forgotten += without_file.len();
            for number in without_file {
                library.insert(number, CachedParts::default());
            }
        }
        Ok(())
    }

    fn lock_cache(&self) -> RwLockWriteGuard<'_, ()> {
        self.cache_lock
            .write()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

fn is_absent(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|err| err.kind() == io::ErrorKind::NotFound)
}

fn song_number(song_id: &str) -> Option<u128> {
    is_song_id(song_id)
        .then(|| u128::from_str_radix(song_id, 16).ok())
        .flatten()
}

fn song_id_of(number: u128) -> String {
    format!("{number:032x}")
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, mpsc};
    use std::thread;
    use std::time::Duration;

    use streamline_core::media_protocol::{ART_SIZES, ArtFormat, art_path, peaks_path};
    use streamline_core::pool::Lane;
    use streamline_db::folder_entries;
    use streamline_db::folders::ALL_MEDIA;
    use streamline_db::songs::{Song, SongAnalysis};

    use super::*;
    use crate::testing::TestLibrary;

    const WAIT: Duration = Duration::from_secs(60);

    struct Setup {
        test: TestLibrary,
        reader: Arc<Mutex<Connection>>,
        cache_lock: Arc<RwLock<()>>,
        cache: PathBuf,
    }

    impl Setup {
        fn new() -> Self {
            let test = TestLibrary::new();
            Self {
                reader: Arc::new(Mutex::new(test.open_database())),
                cache_lock: Arc::default(),
                cache: test.cache(),
                test,
            }
        }

        /// Adds a song for each name, with all its files in the cache, as the analysis does. The
        /// covers are a JPEG and a PNG in turns.
        fn add_analysed(&self, names: &[&str]) -> Vec<String> {
            let paths: Vec<String> = names.iter().map(|name| format!("/m/{name}.mp3")).collect();
            let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
            let song_ids = self.test.add_to_library(&paths);
            for (song_id, format) in song_ids.iter().zip(ArtFormat::ALL.into_iter().cycle()) {
                self.analyse(song_id, format);
            }
            song_ids
        }

        /// What the analysis does at its end.
        fn analyse(&self, song_id: &str, format: ArtFormat) {
            for level in 0..3 {
                create(&peaks_path(&self.cache, song_id, level));
            }
            create(&self.cache.join(format!("seek-points/{song_id}.bin")));
            for size in ART_SIZES {
                create(&art_path(&self.cache, song_id, size, format));
            }
            let song_id = song_id.to_owned();
            self.test.write(move |conn| {
                let analysis = SongAnalysis {
                    duration_sec: Some(3.0),
                    loudness_lufs: None,
                    true_peak_dbtp: None,
                    cue_in_ms: 0,
                    cue_out_ms: 3_000,
                    has_cover_art: true,
                    stops_early: false,
                };
                songs::set_analysis(conn, &song_id, &analysis, 1).map(drop)
            });
        }

        fn remove(&self, song_id: &str) {
            self.test
                .library
                .remove_from_library(&[song_id.to_owned()])
                .unwrap();
        }

        /// Starts a sweep on the pool, as the pass does.
        fn start(&self) -> mpsc::Receiver<Swept> {
            let (sender, swept) = mpsc::channel();
            let reader = Arc::clone(&self.reader);
            let writer = Arc::clone(&self.test.writer);
            let cache_lock = Arc::clone(&self.cache_lock);
            let cache = self.cache.clone();
            drop(
                self.test
                    .pool
                    .submit(Lane::Bulk, "sweep", move |cancel| {
                        let sweep = CacheSweep {
                            reader: &reader,
                            writer: &writer,
                            cache_dir: &cache,
                            cache_lock: &cache_lock,
                            cancel,
                        };
                        sender.send(sweep.run().unwrap())
                    })
                    .unwrap(),
            );
            swept
        }

        fn sweep(&self) -> Swept {
            self.start().recv_timeout(WAIT).unwrap()
        }

        /// How many files the cache has of the song.
        fn files_of(&self, song_id: &str) -> usize {
            cache_files(&self.cache, song_id)
                .iter()
                .flat_map(|(_, paths)| paths)
                .filter(|path| path.exists())
                .count()
        }

        fn needs_analysis(&self, song_id: &str) -> bool {
            songs::get(&self.test.reader, song_id)
                .unwrap()
                .unwrap()
                .needs_analysis()
        }
    }

    fn put_back(conn: &Connection, song_id: &str) -> Result<(), Error> {
        folder_entries::insert(conn, ALL_MEDIA, 0, &[song_id]).map(drop)
    }

    fn create(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "x").unwrap();
    }

    const NOTHING: Swept = Swept {
        deleted: 0,
        failed: 0,
        forgotten: 0,
    };

    #[test]
    fn a_file_that_is_put_back_after_its_files_were_deleted_is_analysed_again() {
        let setup = Setup::new();
        let song_id = setup.add_analysed(&["a"]).remove(0);
        let original = songs::get(&setup.test.reader, &song_id).unwrap().unwrap();
        let changed = Song {
            id: song_id_of(7),
            ..original.clone()
        };
        let (old_id, broken) = (song_id.clone(), changed.clone());
        setup.test.write(move |conn| {
            songs::set_file(conn, &old_id, &broken)?;
            songs::set_analysis_failed(conn, &broken.id).map(drop)
        });

        setup.sweep();
        assert_eq!(setup.files_of(&song_id), 0);
        setup
            .test
            .write(move |conn| songs::set_file(conn, &changed.id, &original).map(drop));

        assert!(setup.needs_analysis(&song_id));
    }

    #[test]
    fn the_files_of_songs_that_are_gone_are_deleted_and_the_others_stay() {
        let setup = Setup::new();
        let names: Vec<String> = (0..2 * BATCH + 3).map(|index| index.to_string()).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let song_ids = setup.add_analysed(&names);
        let (kept, removed) = song_ids.split_at(2);
        for song_id in removed {
            setup.remove(song_id);
        }
        // Of a file that changed: no song has the id any more.
        let changed = song_id_of(7);
        create(&peaks_path(&setup.cache, &changed, 0));

        let swept = setup.sweep();

        assert_eq!(
            swept,
            Swept {
                deleted: removed.len() * 6 + 1,
                ..NOTHING
            }
        );
        assert!(kept.iter().all(|song_id| setup.files_of(song_id) == 6));
        assert!(kept.iter().all(|song_id| !setup.needs_analysis(song_id)));
        assert!(removed.iter().all(|song_id| setup.files_of(song_id) == 0));
        assert_eq!(setup.sweep(), NOTHING);
    }

    #[test]
    fn a_removed_song_that_comes_back_after_the_sweep_is_analysed_again() {
        let setup = Setup::new();
        let song_id = setup.add_analysed(&["a"]).remove(0);
        setup.remove(&song_id);
        assert!(!setup.needs_analysis(&song_id));
        setup.sweep();

        let back = song_id.clone();
        setup.test.write(move |conn| put_back(conn, &back));

        assert!(setup.needs_analysis(&song_id));
    }

    #[test]
    fn a_song_that_comes_back_during_the_sweep_keeps_its_files_or_is_analysed_again() {
        for comes_back_first in [true, false] {
            let setup = Setup::new();
            let song_id = setup.add_analysed(&["a"]).remove(0);
            setup.remove(&song_id);
            let writing = setup.cache_lock.read().unwrap();
            let swept = setup.start();
            // Long enough for the sweep to read that the song is gone, and to wait for the lock.
            thread::sleep(Duration::from_millis(300));
            let stalled = setup.test.stall_writer();
            let back = song_id.clone();
            let put_song_back = || {
                setup
                    .test
                    .writer
                    .write(move |conn| put_back(conn, &back))
                    .unwrap()
            };
            let is_back = if comes_back_first {
                let is_back = put_song_back();
                drop(writing);
                is_back
            } else {
                drop(writing);
                // Long enough for the sweep to ask the writer.
                thread::sleep(Duration::from_millis(300));
                put_song_back()
            };
            drop(stalled);
            swept.recv_timeout(WAIT).unwrap();
            is_back.blocking_recv().unwrap().unwrap();

            let files = setup.files_of(&song_id);
            assert!(songs::is_in_library(&setup.test.reader, &song_id).unwrap());
            if comes_back_first {
                assert_eq!(files, 6);
                assert!(!setup.needs_analysis(&song_id));
            } else {
                assert_eq!(files, 0);
                assert!(setup.needs_analysis(&song_id));
            }
        }
    }

    #[test]
    fn a_sweep_waits_while_the_analysis_writes_files() {
        let setup = Setup::new();
        let unfinished = setup.cache.join("peaks/0/.writing-a1b2c3.tmp");
        create(&unfinished);
        let writing = setup.cache_lock.read().unwrap();

        let swept = setup.start();

        assert!(swept.recv_timeout(Duration::from_millis(300)).is_err());
        assert!(unfinished.exists());
        // It is finished as the analysis lets go.
        let finished = peaks_path(&setup.cache, &song_id_of(1), 0);
        fs::rename(&unfinished, &finished).unwrap();
        drop(writing);
        swept.recv_timeout(WAIT).unwrap();
    }

    #[test]
    fn unfinished_files_that_a_crash_left_are_deleted() {
        let setup = Setup::new();
        let kept = setup.add_analysed(&["a"]).remove(0);
        for folder in ["art/64", "art/256", "peaks/0", "peaks/2", "seek-points"] {
            create(&setup.cache.join(folder).join(".writing-a1b2c3.tmp"));
        }

        assert_eq!(
            setup.sweep(),
            Swept {
                deleted: 5,
                ..NOTHING
            }
        );
        assert_eq!(setup.files_of(&kept), 6);
    }

    #[test]
    fn only_a_file_with_the_name_and_the_place_of_a_cache_file_goes() {
        let setup = Setup::new();
        let gone = song_id_of(0xabcdef);
        let others: Vec<PathBuf> = [
            format!("{gone}.jpg"),
            format!("art/{gone}.jpg"),
            format!("art/128/{gone}.jpg"),
            format!("art/64/{gone}.bin"),
            format!("art/64/{gone}"),
            format!("art/64/{gone}.jpg.bak"),
            format!("art/64/{gone}.JPG"),
            format!("art/64/{gone}.PNG"),
            format!("art/128/{gone}.png"),
            format!("art/{gone}.png"),
            format!("art/64/{}.jpg", gone.to_uppercase()),
            format!("art/64/{gone}0.jpg"),
            "art/64/notes.jpg".to_owned(),
            "art/64/.tmp".to_owned(),
            ".writing-a1b2c3.tmp".to_owned(),
            format!("peaks/3/{gone}.bin"),
            format!("peaks/0/{gone}.jpg"),
            format!("peaks/0/{gone}.png"),
            format!("peaks/0/deeper/{gone}.bin"),
            format!("seek-points/0/{gone}.bin"),
            format!("plugins/{gone}.bin"),
        ]
        .iter()
        .map(|path| setup.cache.join(path))
        .collect();
        for path in &others {
            create(path);
        }
        // Folders with the name of a cache file.
        let folders = ArtFormat::ALL.map(|format| art_path(&setup.cache, &gone, 256, format));
        for folder in &folders {
            create(&folder.join("inside.txt"));
        }

        assert_eq!(setup.sweep(), NOTHING);

        for path in &others {
            assert!(path.exists(), "{path:?}");
        }
        assert!(
            folders
                .iter()
                .all(|folder| folder.join("inside.txt").exists())
        );
    }

    #[cfg(unix)]
    #[test]
    fn no_link_is_followed() {
        use std::os::unix::fs::symlink;

        let setup = Setup::new();
        let song_id = setup.add_analysed(&["a"]).remove(0);
        let gone = song_id_of(1);
        let outside = tempfile::tempdir().unwrap();
        let precious = outside.path().join(format!("{gone}.jpg"));
        create(&precious);
        // A link in the place of a file.
        let link = art_path(&setup.cache, &gone, 256, ArtFormat::Jpeg);
        symlink(&precious, &link).unwrap();
        // A link in the place of a folder, for a folder with files of the cache itself too.
        fs::remove_dir_all(setup.cache.join("art/64")).unwrap();
        symlink(outside.path(), setup.cache.join("art/64")).unwrap();
        let elsewhere = outside.path().join("peaks");
        fs::rename(setup.cache.join("peaks"), &elsewhere).unwrap();
        fs::write(elsewhere.join("0").join(format!("{gone}.bin")), "x").unwrap();
        symlink(&elsewhere, setup.cache.join("peaks")).unwrap();

        let swept = setup.sweep();

        assert_eq!(swept, NOTHING);
        assert!(precious.exists());
        assert!(link.is_symlink());
        assert!(elsewhere.join("0").join(format!("{gone}.bin")).exists());
        assert!(!setup.needs_analysis(&song_id));
    }

    #[test]
    fn a_song_whose_files_are_gone_is_analysed_again() {
        let setup = Setup::new();
        let song_ids = setup.add_analysed(&["a", "b", "c", "d", "e", "f"]);
        fs::remove_file(peaks_path(&setup.cache, &song_ids[2], 2)).unwrap();
        for (song_id, size, format) in [
            (&song_ids[4], 64, ArtFormat::Jpeg),
            (&song_ids[5], 256, ArtFormat::Png),
        ] {
            fs::remove_file(art_path(&setup.cache, song_id, size, format)).unwrap();
        }

        assert_eq!(
            setup.sweep(),
            Swept {
                forgotten: 3,
                ..NOTHING
            }
        );
        let need_analysis: Vec<bool> = song_ids
            .iter()
            .map(|song_id| setup.needs_analysis(song_id))
            .collect();
        assert_eq!(need_analysis, [false, false, true, false, true, true]);
        assert_eq!(setup.sweep(), NOTHING);

        fs::remove_dir_all(&setup.cache).unwrap();
        assert_eq!(setup.sweep().forgotten, 3);
        assert!(song_ids.iter().all(|song_id| setup.needs_analysis(song_id)));
    }

    #[test]
    fn a_cancelled_sweep_stops() {
        let setup = Setup::new();
        let song_ids = setup.add_analysed(&["a"]);
        setup.remove(&song_ids[0]);
        let writing = setup.cache_lock.read().unwrap();
        let swept = setup.start();
        thread::sleep(Duration::from_millis(200));

        setup.test.pool.cancel_key("sweep");
        drop(writing);

        assert_eq!(swept.recv_timeout(WAIT).unwrap(), NOTHING);
        assert_eq!(setup.files_of(&song_ids[0]), 6);
    }
}
