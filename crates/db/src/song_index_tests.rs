//! The `song_search` index: it holds the text of the songs whatever is written, and a search
//! finds the same with it as without it.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use rand::rngs::StdRng;
use rand::seq::IndexedRandom;
use rand::{Rng, SeedableRng};
use rusqlite::{Connection, ToSql};

use crate::folder_entries::{self, MovedEntry, SortDirection, SortField};
use crate::folders::{self, ALL_MEDIA, Folder};
use crate::song_search::{PAGE_SIZE, SearchQuery, entry_ids, search};
use crate::songs::{self, FileSet, Song, SongAnalysis};
use crate::{migrate, open_with, song_id, test_db};

const POP: &str = "pop";
const ROCK: &str = "rock";

/// Fails when the index doesn't hold exactly the text that the songs have now.
fn assert_index_holds_the_songs(conn: &Connection) {
    conn.execute(
        "INSERT INTO song_search (song_search, rank) VALUES ('integrity-check', 1)",
        [],
    )
    .unwrap();
}

/// The entry ids that `LIKE` finds when it reads every song of the list, which is how the search
/// worked before it had an index.
fn found_by_reading_every_song(conn: &Connection, folder_id: &str, text: &str) -> Vec<i64> {
    let patterns: Vec<String> = text
        .split_whitespace()
        .map(|term| {
            let term = term.replace('\\', r"\\");
            format!("%{}%", term.replace('%', r"\%").replace('_', r"\_"))
        })
        .collect();
    let filter: String = (2..patterns.len() + 2)
        .map(|number| {
            format!(
                r" AND (title LIKE ?{number} ESCAPE '\' OR artist LIKE ?{number} ESCAPE '\'
                   OR album LIKE ?{number} ESCAPE '\' OR path LIKE ?{number} ESCAPE '\')"
            )
        })
        .collect();
    let mut parameters: Vec<&dyn ToSql> = vec![&folder_id];
    parameters.extend(patterns.iter().map(|pattern| pattern as &dyn ToSql));
    conn.prepare(&format!(
        "SELECT folder_entries.id FROM folder_entries JOIN songs ON songs.id = song_id
         WHERE folder_id = ?1{filter} ORDER BY position"
    ))
    .unwrap()
    .query_map(parameters.as_slice(), |row| row.get(0))
    .unwrap()
    .collect::<Result<_, _>>()
    .unwrap()
}

/// Searches the list for the text in each way there is, and returns how many entries match.
fn assert_finds_what_reading_every_song_finds(
    conn: &Connection,
    folder_id: &str,
    text: &str,
) -> usize {
    let expected = found_by_reading_every_song(conn, folder_id, text);
    let expected_range: Vec<i64> = expected.iter().copied().skip(1).take(3).collect();

    let all = entry_ids(conn, folder_id, text, false, 0, u32::MAX).unwrap();
    let range = entry_ids(conn, folder_id, text, false, 1, 3).unwrap();
    let page = search(
        conn,
        &SearchQuery {
            folder_id: folder_id.to_owned(),
            text: text.to_owned(),
            offset: 1,
            limit: 3,
            only_marked: false,
        },
    )
    .unwrap();

    assert_eq!(all, expected, "{text:?} in {folder_id}");
    assert_eq!(range, expected_range, "a range of {text:?} in {folder_id}");
    let on_page: Vec<i64> = page.items.iter().map(|item| item.entry_id).collect();
    assert_eq!(on_page, expected_range, "a page of {text:?} in {folder_id}");
    assert_eq!(page.total as usize, expected.len(), "{text:?}");
    expected.len()
}

fn song(path: &str, file_mtime: i64, title: Option<&str>) -> Song {
    Song {
        id: song_id(path, 1, file_mtime),
        path: path.to_owned(),
        file_size: 1,
        file_mtime,
        title: title.map(str::to_owned),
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
        missing: false,
        peaks_key: None,
        analyzed_at: None,
        analysis_failed_key: None,
        analysis_failed_version: None,
        artwork_key: None,
    }
}

/// Adds a song with each title to All media, at `/m/0.mp3` and on.
fn add_titles<'a>(conn: &Connection, titles: impl IntoIterator<Item = &'a str>) {
    let transaction = conn.unchecked_transaction().unwrap();
    for (number, title) in titles.into_iter().enumerate() {
        let song = song(&format!("/m/{number}.mp3"), 1, Some(title));
        songs::upsert(conn, &song).unwrap();
        folder_entries::insert(conn, ALL_MEDIA, number as i64, &[&song.id]).unwrap();
    }
    transaction.commit().unwrap();
}

fn found_paths(conn: &Connection, text: &str) -> Vec<String> {
    let query = SearchQuery {
        folder_id: ALL_MEDIA.to_owned(),
        text: text.to_owned(),
        offset: 0,
        limit: PAGE_SIZE,
        only_marked: false,
    };
    let items = search(conn, &query).unwrap().items.into_iter();
    items.map(|item| item.song.path).collect()
}

#[test]
fn what_a_user_types_is_text_and_never_syntax_of_the_index() {
    let (_dir, conn) = test_db();
    add_titles(
        &conn,
        [
            r#"Say "Hello" twice"#,
            "Say Hello twice",
            "Star* one",
            "Starling one",
            "One-two-three",
            "two NEAR(one three, 5)",
            "Rock AND Roll",
            "Rock Roll",
            "title:rock",
            "^start {of} (it) + more",
        ],
    );

    for (text, expected) in [
        (r#""Hello""#, vec![0]),
        (r#"""""#, vec![]),
        (r#""Say""#, vec![]),
        ("star*", vec![2]),
        ("*tar", vec![]),
        ("-two-", vec![4]),
        ("-two", vec![4]),
        ("NEAR(one", vec![5]),
        ("near(one three,", vec![5]),
        ("NEAR", vec![5]),
        ("rock and roll", vec![6]),
        ("rock OR roll", vec![]),
        ("rock NOT roll", vec![]),
        ("title:rock", vec![8]),
        ("artist:rock", vec![]),
        ("title:", vec![8]),
        ("^start", vec![9]),
        ("{of}", vec![9]),
        ("(it)", vec![9]),
        ("(((", vec![]),
        ("+++", vec![]),
    ] {
        let paths: Vec<String> = expected.iter().map(|n| format!("/m/{n}.mp3")).collect();

        assert_eq!(found_paths(&conn, text), paths, "{text:?}");
        assert_finds_what_reading_every_song_finds(&conn, ALL_MEDIA, text);
    }
}

#[test]
fn a_nul_in_a_search_finds_what_it_did_without_the_index() {
    let (_dir, conn) = test_db();
    add_titles(&conn, ["Rock Roll", "Roll on", "ab\0cdef", "Seldom"]);

    for text in [
        "\0",
        "\0\0\0\0",
        "roll\0",
        "ro\0ll",
        "roll\0on rock",
        "cdef",
        "ab\0c",
        "\0def",
    ] {
        assert_finds_what_reading_every_song_finds(&conn, ALL_MEDIA, text);
    }
}

#[test]
fn the_most_terms_of_the_most_characters_can_be_searched() {
    let (_dir, conn) = test_db();
    // No three characters in a row are there twice, so the index is asked for each of them.
    let characters: Vec<char> = ('\u{4e00}'..).take(2_000).collect();
    let terms: Vec<String> = characters
        .chunks(100)
        .map(|term| term.iter().collect())
        .collect();
    let long_title = terms.concat();
    let titles = ["a", "b", "c", "d", &long_title];
    add_titles(&conn, titles);

    assert_eq!(found_paths(&conn, &terms.join(" ")), ["/m/4.mp3"]);
}

/// How many steps SQLite takes to find the entries.
fn steps_to_find(conn: &mut Connection, text: &str) -> u32 {
    let steps = Arc::new(AtomicU32::new(0));
    let counted = Arc::clone(&steps);
    let count = move || {
        counted.fetch_add(1, Ordering::Relaxed);
        false
    };
    conn.progress_handler(1, Some(count)).unwrap();
    entry_ids(conn, ALL_MEDIA, text, false, 0, u32::MAX).unwrap();
    conn.progress_handler(0, None::<fn() -> bool>).unwrap();
    steps.load(Ordering::Relaxed)
}

#[test]
fn a_term_that_few_songs_have_does_not_read_every_song() {
    let (_dir, mut conn) = test_db();
    let mut titles = ["Common"; 2_000];
    titles[70] = "Common and seldom";
    add_titles(&conn, titles);

    let every_song = steps_to_find(&mut conn, "on");
    for text in ["seldom", "nothing", "on seldom", "common seldom"] {
        let steps = steps_to_find(&mut conn, text);
        assert!(steps * 5 < every_song, "{text}: {steps} of {every_song}");
    }
}

#[test]
fn a_song_from_before_the_index_is_in_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("streamline.db");
    let old = open_with(&path, |conn| migrate::migrate_up_to(conn, 11)).unwrap();
    // `add_titles` needs the columns of today.
    for (number, title) in ["Yesterday", "Help!", "So What", "Blue in Green", "Naima"]
        .into_iter()
        .enumerate()
    {
        old.execute(
            "INSERT INTO songs (id, path, file_size, file_mtime, title, added_at)
             VALUES (?1, '/m/' || ?1 || '.mp3', 1, 1, ?2, 1)",
            [&number.to_string(), title],
        )
        .unwrap();
        folder_entries::insert(&old, ALL_MEDIA, number as i64, &[&number.to_string()]).unwrap();
    }
    drop(old);

    let conn = crate::open(&path).unwrap();

    assert_index_holds_the_songs(&conn);
    assert_eq!(found_paths(&conn, "blue"), ["/m/3.mp3"]);
}

#[test]
fn a_vacuum_keeps_the_index() {
    let (_dir, conn) = test_db();
    add_titles(&conn, ["One", "Two", "Three", "Four", "Five"]);
    conn.execute("DELETE FROM songs WHERE title = 'Two'", [])
        .unwrap();

    // The app never does this, but the user can with another tool. The index goes by the rowid,
    // which a vacuum may change in some tables.
    conn.execute_batch("VACUUM").unwrap();

    assert_index_holds_the_songs(&conn);
}

/// Texts with other cases of the same letters, letters that the index takes for one another
/// (the Kelvin sign for a k), characters with a meaning to `LIKE` or to the index, and scripts
/// without spaces.
const TEXTS: [&str; 16] = [
    "Yesterday",
    "YESTERDAY once more",
    "y\u{e9}sterday",
    "Y\u{c9}STERDAY",
    "ye\u{301}sterday",
    "Kelvin's \u{212a}elvin",
    "mi\u{17f}\u{17f}ing Stra\u{df}e",
    "",
    "a",
    "ab",
    "100% \"pure\" _under_ back\\slash",
    "rock\0roll",
    "NEAR(one two) AND title:three*",
    "\u{6771}\u{4eac}\u{306e}\u{591c}",
    "x\u{fffe}yz\u{ffff}",
    "\u{1f3b5}\u{1f3b6}\u{1f3b7} live",
];

fn random_song(rng: &mut StdRng) -> Song {
    let mut text = || {
        let text = TEXTS.choose(rng).unwrap();
        (rng.random_bool(0.8)).then(|| (*text).to_owned())
    };
    let (title, artist, album) = (text(), text(), text());
    let number: u32 = rng.random_range(0..60);
    let path = format!(
        "/music/{}/{number}.mp3",
        TEXTS[number as usize % TEXTS.len()]
    );
    Song {
        artist,
        album,
        ..song(&path, rng.random_range(0..1_000_000), title.as_deref())
    }
}

fn random_search(rng: &mut StdRng) -> String {
    let terms: Vec<String> = (0..rng.random_range(1..=3))
        .map(|_| {
            let characters: Vec<char> = TEXTS.choose(rng).unwrap().chars().collect();
            let start = rng.random_range(0..=characters.len());
            let length = rng.random_range(1..=6);
            let part: String = characters.iter().skip(start).take(length).collect();
            match rng.random_range(0..4) {
                0 => part.to_uppercase(),
                1 => part.to_lowercase(),
                2 => part.to_ascii_uppercase(),
                _ => part,
            }
        })
        .collect();
    terms.join(" ")
}

fn stored_song(conn: &Connection, rng: &mut StdRng) -> Option<Song> {
    let ids: Vec<String> = conn
        .prepare("SELECT id FROM songs ORDER BY rowid")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    songs::get(conn, ids.choose(rng)?).unwrap()
}

/// Up to five entries of the folder, from a random place on.
fn some_entries(conn: &Connection, rng: &mut StdRng, folder_id: &str) -> Vec<i64> {
    let length = folder_entries::count(conn, folder_id).unwrap() as u32;
    let offset = rng.random_range(0..=length);
    let entries = folder_entries::list(conn, folder_id, offset, 5).unwrap();
    entries.into_iter().map(|entry| entry.id).collect()
}

fn create_folder(conn: &Connection, folder_id: &str) {
    let folder = Folder {
        id: folder_id.to_owned(),
        parent_id: None,
        name: folder_id.to_owned(),
        created_at: 0,
    };
    folders::create(conn, &folder).unwrap();
}

/// A write with random choices. Returns whether it changed something.
type Change = fn(&Connection, &mut StdRng) -> bool;

/// Each kind of write there is on the songs and the lists.
const CHANGES: [(&str, Change); 11] = [
    ("add a song, or its file again", |conn, rng| {
        let song = random_song(rng);
        songs::upsert(conn, &song).unwrap();
        if folder_entries::are_in_library(conn, &[&song.id]).unwrap() == [false] {
            folder_entries::insert(conn, ALL_MEDIA, 0, &[&song.id]).unwrap();
        }
        let folder_id = *[POP, ROCK].choose(rng).unwrap();
        folder_entries::insert(conn, folder_id, 0, &[&song.id]).unwrap();
        true
    }),
    ("change the file of a song under a new id", |conn, rng| {
        let Some(song) = stored_song(conn, rng) else {
            return false;
        };
        let file_mtime = song.file_mtime + 1;
        let changed = Song {
            id: song_id(&song.path, 1, file_mtime),
            file_mtime,
            ..song
        };
        songs::set_file(conn, &song.id, &changed).unwrap() == FileSet::Set
    }),
    ("change a tag", |conn, rng| {
        let Some(song) = stored_song(conn, rng) else {
            return false;
        };
        let other = random_song(rng);
        let mut retagged = song.clone();
        match rng.random_range(0..3) {
            0 => retagged.title = other.title,
            1 => retagged.artist = other.artist,
            _ => retagged.album = other.album,
        }
        songs::upsert(conn, &retagged).unwrap();
        song != retagged
    }),
    ("locate a song at a free path", |conn, rng| {
        let Some(song) = stored_song(conn, rng) else {
            return false;
        };
        let Song { id, path, .. } = random_song(rng);
        if songs::get_by_path(conn, &path).unwrap().is_some() {
            return false;
        }
        let file = Song {
            id,
            path,
            ..song.clone()
        };
        songs::set_file(conn, &song.id, &file).unwrap() == FileSet::Set
    }),
    ("locate a song at the path of another", |conn, rng| {
        let (Some(song), Some(other)) = (stored_song(conn, rng), stored_song(conn, rng)) else {
            return false;
        };
        let file = Song {
            title: random_song(rng).title,
            ..other
        };
        songs::set_file(conn, &song.id, &file).unwrap() == FileSet::Merged
    }),
    ("note a check and an analysis", |conn, rng| {
        let Some(song) = stored_song(conn, rng) else {
            return false;
        };
        let analysis = SongAnalysis {
            duration_sec: Some(1.0),
            loudness_lufs: Some(-14.0),
            true_peak_dbtp: Some(-1.0),
            cue_in_ms: 0,
            cue_out_ms: 1_000,
            has_cover_art: true,
            stops_early: false,
        };
        songs::set_missing(conn, &song.id, !song.missing).unwrap()
            && songs::set_analysis(conn, &song.id, &analysis, 5).unwrap()
            && songs::set_analysis_failed(conn, &song.id).unwrap()
    }),
    ("remove songs from the library", |conn, rng| {
        let Some(song) = stored_song(conn, rng) else {
            return false;
        };
        !folder_entries::remove_songs(conn, &[song.id])
            .unwrap()
            .is_empty()
    }),
    ("remove songs from a folder", |conn, rng| {
        let entries = some_entries(conn, rng, POP);
        folder_entries::remove(conn, POP, &entries).unwrap() > 0
    }),
    ("merge a folder into another and undo it", |conn, rng| {
        let entries = folder_entries::list(conn, POP, 0, u32::MAX).unwrap();
        let before: Vec<i64> = entries.iter().map(|entry| entry.id).collect();
        let after = folder_entries::move_to_folder(conn, POP, &before, ROCK, 0).unwrap();
        if rng.random_bool(0.5) {
            let moved: Vec<MovedEntry> = before
                .iter()
                .zip(&after)
                .map(|(&before, &after)| MovedEntry { before, after })
                .collect();
            folder_entries::move_back(conn, ROCK, &moved, POP).unwrap();
        }
        !after.is_empty()
    }),
    ("sort a list and undo it", |conn, rng| {
        let (field, direction) = (SortField::Title, SortDirection::Descending);
        let sorted = folder_entries::sort(conn, ALL_MEDIA, field, direction).unwrap();
        rng.random_bool(0.5)
            && folder_entries::restore_order(conn, ALL_MEDIA, &sorted.after, &sorted.before)
                .unwrap()
    }),
    ("delete a folder", |conn, _| {
        let deleted = folders::delete(conn, ROCK).unwrap();
        create_folder(conn, ROCK);
        deleted
    }),
];

#[test]
fn the_index_holds_the_songs_through_a_random_mix_of_every_write() {
    let (_dir, conn) = test_db();
    let rng = &mut StdRng::seed_from_u64(234);
    create_folder(&conn, POP);
    create_folder(&conn, ROCK);
    let mut times_changed = [0; CHANGES.len()];
    let mut matches = 0;

    for _ in 0..200 {
        // As the writer runs them: some writes in one transaction, each in its own savepoint, so
        // one that fails only undoes itself.
        conn.execute_batch("BEGIN").unwrap();
        for _ in 0..10 {
            let kind = rng.random_range(0..CHANGES.len());
            conn.execute_batch("SAVEPOINT write").unwrap();
            let changed = CHANGES[kind].1(&conn, rng);
            if rng.random_bool(0.1) {
                conn.execute_batch("ROLLBACK TO write").unwrap();
            } else if changed {
                times_changed[kind] += 1;
            }
            conn.execute_batch("RELEASE write").unwrap();
        }
        conn.execute_batch("COMMIT").unwrap();

        assert_index_holds_the_songs(&conn);
        for folder_id in [ALL_MEDIA, POP, ROCK].repeat(5) {
            let text = random_search(rng);
            matches += assert_finds_what_reading_every_song_finds(&conn, folder_id, &text);
        }
    }

    assert!(matches > 1_000, "only {matches} matches");
    for ((what, _), times) in CHANGES.iter().zip(times_changed) {
        assert!(times >= 20, "{what}: only {times} times");
    }
}
