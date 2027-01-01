//! Pages of a list, with or without search text.

use rusqlite::{Connection, ToSql};

use crate::Error;
use crate::songs::{self, Song};

/// The most items one page holds.
pub const PAGE_SIZE: u32 = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    /// The list: a folder, or [`ALL_MEDIA`](crate::folders::ALL_MEDIA) to search the whole
    /// library.
    pub folder_id: String,
    pub text: String,
    pub offset: u32,
    pub limit: u32,
    /// Only the songs with a mark: the file is missing, or a deck can't play the song, or not to
    /// its end.
    pub only_marked: bool,
}

/// An entry of the list, with its song.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub entry_id: i64,
    pub position: i64,
    pub song: Song,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchPage {
    pub items: Vec<Item>,
    /// How many items match, over all pages.
    pub total: u32,
}

/// A page of the list's items that contain every whitespace-separated term of the query text in
/// their title, artist, album or path, in the order of the list. Missing items are in it too.
/// With [`SearchQuery::only_marked`] only the items with a mark do. Blank text matches every item,
/// and without that filter the page is then a range lookup on the position.
///
/// Matching ignores case for ASCII only, which is as far as SQLite's `LIKE` goes. The total and
/// the page come from one snapshot, so they agree while the writer writes. It can't run inside
/// a transaction.
pub fn search(conn: &Connection, query: &SearchQuery) -> Result<SearchPage, Error> {
    let limit = query.limit.min(PAGE_SIZE);
    let terms: Vec<&str> = query.text.split_whitespace().collect();
    let _snapshot = conn.unchecked_transaction()?;
    if terms.is_empty() && !query.only_marked {
        let total = conn.query_row(
            "SELECT COUNT(*) FROM folder_entries WHERE folder_id = ?1",
            [&query.folder_id],
            |row| row.get(0),
        )?;
        let items = conn
            .prepare(LIST_PAGE)?
            .query_map(
                rusqlite::params![query.folder_id, query.offset, limit],
                item_from_row,
            )?
            .collect::<Result<_, _>>()?;
        return Ok(SearchPage { items, total });
    }

    let matches = matching_entries(
        conn,
        &query.folder_id,
        &terms,
        query.only_marked,
        0,
        u32::MAX,
    )?;
    let mut item = conn.prepare(ITEM)?;
    let items = matches
        .iter()
        .skip(query.offset as usize)
        .take(limit as usize)
        .map(|entry_id| item.query_row([entry_id], item_from_row))
        .collect::<Result<_, _>>()?;
    Ok(SearchPage {
        items,
        total: matches.len() as u32,
    })
}

/// The entry ids of the list's items that match the text and the filter, from the `offset`th on and at most
/// `limit`, in the order of the list. It matches as [`search`] does, but answers with nothing
/// but ids and is not cut to a page, so the webview can select a whole list with one call.
pub fn entry_ids(
    conn: &Connection,
    folder_id: &str,
    text: &str,
    only_marked: bool,
    offset: u32,
    limit: u32,
) -> Result<Vec<i64>, Error> {
    let terms: Vec<&str> = text.split_whitespace().collect();
    if !terms.is_empty() || only_marked {
        return matching_entries(conn, folder_id, &terms, only_marked, offset, limit);
    }
    let end = i64::from(offset) + i64::from(limit);
    Ok(conn
        .prepare(
            "SELECT id FROM folder_entries
             WHERE folder_id = ?1 AND position >= ?2 AND position < ?3
             ORDER BY position",
        )?
        .query_map(rusqlite::params![folder_id, offset, end], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

/// The ids of the folder's entries that have each of the terms in their title, artist, album or
/// path, and with `only_marked` also a mark, from the `offset`th on and at most `limit`, in the
/// order of the folder.
fn matching_entries(
    conn: &Connection,
    folder_id: &str,
    terms: &[&str],
    only_marked: bool,
    offset: u32,
    limit: u32,
) -> Result<Vec<i64>, Error> {
    let index_query = index_query(terms);
    let from = if finds_few(conn, folder_id, &index_query)? {
        INDEXED_ENTRIES
    } else {
        EVERY_ENTRY
    };
    let patterns: Vec<String> = terms.iter().map(|term| like_pattern(term)).collect();
    let mut filter: String = (5..patterns.len() + 5)
        .map(|number| {
            let in_any_field = ["title", "artist", "album", "path"]
                .map(|column| format!("songs.{column} LIKE ?{number} ESCAPE '\\'"))
                .join(" OR ");
            format!(" AND ({in_any_field})")
        })
        .collect();
    if only_marked {
        filter.push_str(" AND ");
        filter.push_str(songs::HAS_MARK);
    }
    let mut parameters: Vec<&dyn ToSql> = vec![&folder_id, &index_query, &limit, &offset];
    parameters.extend(patterns.iter().map(|pattern| pattern as &dyn ToSql));
    Ok(conn
        .prepare(&format!(
            "SELECT folder_entries.id {from}{filter}
             ORDER BY folder_entries.position LIMIT ?3 OFFSET ?4"
        ))?
        .query_map(parameters.as_slice(), |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

/// The entries of folder `?1`, in its order.
const EVERY_ENTRY: &str = "FROM folder_entries JOIN songs ON songs.id = folder_entries.song_id
     WHERE folder_entries.folder_id = ?1";

/// The entries of folder `?1` whose songs the index finds for `?2`. The index is read first: the
/// cross joins keep SQLite to this order.
const INDEXED_ENTRIES: &str = "FROM song_search
     CROSS JOIN songs ON songs.rowid = song_search.rowid
     CROSS JOIN folder_entries ON folder_entries.song_id = songs.id
     WHERE song_search MATCH ?2 AND folder_entries.folder_id = ?1";

/// Whether the index finds so few songs that looking up their entries is less work than reading
/// every entry of the folder. The two take about as long per song.
fn finds_few(conn: &Connection, folder_id: &str, index_query: &str) -> Result<bool, Error> {
    if index_query.is_empty() {
        return Ok(false);
    }
    // Positions run from 0 without gaps, so the last one tells how long the list is.
    let few: i64 = conn.query_row(
        "SELECT ifnull(MAX(position), 0) / 2 FROM folder_entries WHERE folder_id = ?1",
        [folder_id],
        |row| row.get(0),
    )?;
    let found: i64 = conn.query_row(
        "SELECT COUNT(*) FROM (SELECT 1 FROM song_search WHERE song_search MATCH ?1 LIMIT ?2)",
        rusqlite::params![index_query, few],
        |row| row.get(0),
    )?;
    Ok(found < few)
}

/// Asks the index for the songs with every three characters in a row of the terms. That is each
/// song that matches, and some that don't. Empty when no term has three characters.
///
/// `LIKE` stops at a NUL, and so does this.
fn index_query(terms: &[&str]) -> String {
    let mut quoted = Vec::new();
    for term in terms {
        let characters: Vec<char> = term.chars().take_while(|&c| c != '\0').collect();
        quoted.extend(characters.windows(3).map(|three| {
            let text: String = three.iter().collect();
            format!("\"{}\"", text.replace('"', "\"\""))
        }));
    }
    quoted.join(" AND ")
}

/// Matches `term` anywhere, with the characters `LIKE` treats as wildcards taken literally.
fn like_pattern(term: &str) -> String {
    let mut pattern = String::from("%");
    for character in term.chars() {
        if matches!(character, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(character);
    }
    pattern.push('%');
    pattern
}

fn item_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Item> {
    Ok(Item {
        entry_id: row.get("entry_id")?,
        position: row.get("entry_position")?,
        song: songs::from_row(row)?,
    })
}

/// The entry with id `?1`, with its song.
const ITEM: &str =
    "SELECT folder_entries.id AS entry_id, folder_entries.position AS entry_position, songs.*
     FROM folder_entries JOIN songs ON songs.id = folder_entries.song_id
     WHERE folder_entries.id = ?1";

/// The entries of folder `?1` at positions `?2` up to `?2 + ?3`, with their songs.
const LIST_PAGE: &str =
    "SELECT folder_entries.id AS entry_id, folder_entries.position AS entry_position, songs.*
     FROM folder_entries JOIN songs ON songs.id = folder_entries.song_id
     WHERE folder_entries.folder_id = ?1
         AND folder_entries.position >= ?2 AND folder_entries.position < ?2 + ?3
     ORDER BY folder_entries.position";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folder_entries;
    use crate::folders::{self, ALL_MEDIA, Folder};
    use crate::songs::{SongAnalysis, set_analysis, set_analysis_failed, set_missing};
    use crate::test_db;

    fn add_song(
        conn: &Connection,
        path: &str,
        title: Option<&str>,
        artist: Option<&str>,
    ) -> String {
        let song = Song {
            id: crate::song_id(path, 1, 1),
            path: path.to_string(),
            file_size: 1,
            file_mtime: 1,
            title: title.map(str::to_string),
            artist: artist.map(str::to_string),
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
        };
        songs::upsert(conn, &song).unwrap();
        song.id
    }

    /// Adds the songs to the bottom of All media, and of the folder when it isn't All media.
    fn enter(conn: &Connection, folder_id: &str, song_ids: &[String]) {
        if folder_id != ALL_MEDIA {
            let length = folder_entries::count(conn, folder_id).unwrap();
            folder_entries::insert(conn, folder_id, length, song_ids).unwrap();
        }
        let length = folder_entries::count(conn, ALL_MEDIA).unwrap();
        folder_entries::insert(conn, ALL_MEDIA, length, song_ids).unwrap();
    }

    fn add_folder(conn: &Connection, id: &str) {
        folders::create(
            conn,
            &Folder {
                id: id.to_string(),
                parent_id: None,
                name: id.to_string(),
                created_at: 0,
            },
        )
        .unwrap();
    }

    fn query(folder_id: &str, text: &str) -> SearchQuery {
        SearchQuery {
            folder_id: folder_id.to_string(),
            text: text.to_string(),
            offset: 0,
            limit: PAGE_SIZE,
            only_marked: false,
        }
    }

    fn marked(folder_id: &str, text: &str) -> SearchQuery {
        SearchQuery {
            only_marked: true,
            ..query(folder_id, text)
        }
    }

    fn paths(page: &SearchPage) -> Vec<&str> {
        page.items
            .iter()
            .map(|item| item.song.path.as_str())
            .collect()
    }

    fn search_paths(conn: &Connection, folder_id: &str, text: &str) -> Vec<String> {
        let page = search(conn, &query(folder_id, text)).unwrap();
        paths(&page).into_iter().map(str::to_string).collect()
    }

    /// Yesterday, Help! and So What, in that order, in All media.
    fn seed_beatles_and_miles(conn: &Connection) {
        let yesterday = add_song(
            conn,
            "/music/rock/yesterday.mp3",
            Some("Yesterday"),
            Some("The Beatles"),
        );
        let help = add_song(
            conn,
            "/music/rock/help.mp3",
            Some("Help!"),
            Some("The Beatles"),
        );
        let so_what = add_song(
            conn,
            "/music/jazz/so-what.flac",
            Some("So What"),
            Some("Miles Davis"),
        );
        conn.execute(
            "UPDATE songs SET album = 'Help!' WHERE artist = 'The Beatles'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE songs SET album = 'Kind of Blue' WHERE artist = 'Miles Davis'",
            [],
        )
        .unwrap();
        enter(conn, ALL_MEDIA, &[yesterday, help, so_what]);
    }

    #[test]
    fn blank_text_lists_the_list_in_its_order() {
        let (_dir, conn) = test_db();
        seed_beatles_and_miles(&conn);

        let page = search(&conn, &query(ALL_MEDIA, "")).unwrap();

        assert_eq!(
            paths(&page),
            [
                "/music/rock/yesterday.mp3",
                "/music/rock/help.mp3",
                "/music/jazz/so-what.flac"
            ]
        );
        assert_eq!(page.total, 3);
        let positions: Vec<i64> = page.items.iter().map(|item| item.position).collect();
        assert_eq!(positions, [0, 1, 2]);
        assert_eq!(search(&conn, &query(ALL_MEDIA, " \t ")).unwrap(), page);
    }

    #[test]
    fn a_page_holds_the_entry_ids_of_the_list() {
        let (_dir, conn) = test_db();
        let song = add_song(&conn, "/m/a.mp3", Some("A"), None);
        add_folder(&conn, "pop");
        let all_media_ids = folder_entries::insert(&conn, ALL_MEDIA, 0, &[&song]).unwrap();
        let pop_ids = folder_entries::insert(&conn, "pop", 0, &[&song, &song]).unwrap();

        let entry_ids = |folder_id, text| -> Vec<i64> {
            search(&conn, &query(folder_id, text))
                .unwrap()
                .items
                .iter()
                .map(|item| item.entry_id)
                .collect()
        };

        assert_eq!(entry_ids(ALL_MEDIA, ""), all_media_ids);
        assert_eq!(entry_ids("pop", ""), pop_ids);
        assert_eq!(entry_ids("pop", "a"), pop_ids);
    }

    #[test]
    fn text_matches_the_title_artist_album_and_path() {
        let (_dir, conn) = test_db();
        seed_beatles_and_miles(&conn);

        assert_eq!(
            search_paths(&conn, ALL_MEDIA, "yesterday"),
            ["/music/rock/yesterday.mp3"]
        );
        assert_eq!(
            search_paths(&conn, ALL_MEDIA, "davis"),
            ["/music/jazz/so-what.flac"]
        );
        assert_eq!(
            search_paths(&conn, ALL_MEDIA, "kind of"),
            ["/music/jazz/so-what.flac"]
        );
        assert_eq!(
            search_paths(&conn, ALL_MEDIA, "so-what.fl"),
            ["/music/jazz/so-what.flac"]
        );
        assert_eq!(search_paths(&conn, ALL_MEDIA, "ssic"), Vec::<String>::new());
    }

    #[test]
    fn matching_ignores_case() {
        let (_dir, conn) = test_db();
        seed_beatles_and_miles(&conn);

        assert_eq!(
            search_paths(&conn, ALL_MEDIA, "BEATLES"),
            ["/music/rock/yesterday.mp3", "/music/rock/help.mp3"]
        );
    }

    #[test]
    fn an_accent_and_the_case_of_a_letter_with_one_count() {
        let (_dir, conn) = test_db();
        let song_ids = [
            add_song(&conn, "/m/lower.mp3", Some("c\u{e9}line"), None),
            add_song(&conn, "/m/upper.mp3", Some("C\u{c9}LINE"), None),
            add_song(&conn, "/m/none.mp3", Some("Celine"), None),
        ];
        enter(&conn, ALL_MEDIA, &song_ids);

        assert_eq!(
            search_paths(&conn, ALL_MEDIA, "C\u{e9}LINE"),
            ["/m/lower.mp3"]
        );
        assert_eq!(
            search_paths(&conn, ALL_MEDIA, "c\u{c9}line"),
            ["/m/upper.mp3"]
        );
        assert_eq!(search_paths(&conn, ALL_MEDIA, "celine"), ["/m/none.mp3"]);
    }

    #[test]
    fn one_and_two_characters_match_alone_and_beside_a_longer_term() {
        let (_dir, conn) = test_db();
        seed_beatles_and_miles(&conn);

        assert_eq!(
            search_paths(&conn, ALL_MEDIA, "z"),
            ["/music/jazz/so-what.flac"]
        );
        assert_eq!(
            search_paths(&conn, ALL_MEDIA, "ye"),
            ["/music/rock/yesterday.mp3"]
        );
        assert_eq!(
            search_paths(&conn, ALL_MEDIA, "beatles ye"),
            ["/music/rock/yesterday.mp3"]
        );
        assert!(search_paths(&conn, ALL_MEDIA, "davis ye").is_empty());
    }

    #[test]
    fn every_term_must_match_in_some_field() {
        let (_dir, conn) = test_db();
        seed_beatles_and_miles(&conn);

        assert_eq!(
            search_paths(&conn, ALL_MEDIA, "beatles yesterday"),
            ["/music/rock/yesterday.mp3"]
        );
        assert_eq!(
            search_paths(&conn, ALL_MEDIA, "  beatles   yesterday  "),
            ["/music/rock/yesterday.mp3"]
        );
        // "Help!" is the title of one song and the album of both.
        assert_eq!(
            search_paths(&conn, ALL_MEDIA, "help beatles"),
            ["/music/rock/yesterday.mp3", "/music/rock/help.mp3"]
        );
        assert!(search_paths(&conn, ALL_MEDIA, "beatles davis").is_empty());
    }

    #[test]
    fn wildcards_and_escapes_in_the_text_match_literally() {
        let (_dir, conn) = test_db();
        let titles = [
            "100% Pure",
            "100 Pure",
            "a_b",
            "axb",
            r"back\slash",
            "backslash",
        ];
        let song_ids: Vec<String> = titles
            .iter()
            .enumerate()
            .map(|(index, title)| add_song(&conn, &format!("/m/{index}.mp3"), Some(title), None))
            .collect();
        enter(&conn, ALL_MEDIA, &song_ids);

        assert_eq!(search_paths(&conn, ALL_MEDIA, "100%"), ["/m/0.mp3"]);
        assert_eq!(search_paths(&conn, ALL_MEDIA, "a_b"), ["/m/2.mp3"]);
        assert_eq!(search_paths(&conn, ALL_MEDIA, r"k\s"), ["/m/4.mp3"]);
    }

    #[test]
    fn search_in_a_folder_finds_its_items_in_its_order() {
        let (_dir, conn) = test_db();
        add_folder(&conn, "pop");
        let first = add_song(&conn, "/m/first.mp3", Some("Song B"), None);
        let second = add_song(&conn, "/m/second.mp3", Some("Song A"), None);
        let elsewhere = add_song(&conn, "/m/elsewhere.mp3", Some("Song C"), None);
        enter(&conn, ALL_MEDIA, std::slice::from_ref(&elsewhere));
        enter(&conn, "pop", &[first.clone(), second.clone()]);
        folder_entries::insert(&conn, "pop", 1, &[&first]).unwrap();

        assert_eq!(
            search_paths(&conn, "pop", "song"),
            ["/m/first.mp3", "/m/first.mp3", "/m/second.mp3"]
        );
        assert_eq!(
            search_paths(&conn, "pop", ""),
            ["/m/first.mp3", "/m/first.mp3", "/m/second.mp3"]
        );
        assert_eq!(search(&conn, &query("pop", "song")).unwrap().total, 3);
    }

    #[test]
    fn search_in_the_whole_library_follows_the_order_of_all_media() {
        let (_dir, conn) = test_db();
        add_folder(&conn, "pop");
        add_folder(&conn, "rock");
        let rock = add_song(&conn, "/m/rock.mp3", Some("Song rock"), None);
        let pop = add_song(&conn, "/m/pop.mp3", Some("Song pop"), None);
        enter(&conn, "rock", std::slice::from_ref(&rock));
        enter(&conn, "pop", std::slice::from_ref(&pop));
        folder_entries::insert(&conn, "pop", 0, &[&rock]).unwrap();

        assert_eq!(
            search_paths(&conn, ALL_MEDIA, "song"),
            ["/m/rock.mp3", "/m/pop.mp3"]
        );
        assert_eq!(
            search_paths(&conn, "pop", "song"),
            ["/m/rock.mp3", "/m/pop.mp3"]
        );
    }

    #[test]
    fn removed_songs_and_songs_without_an_entry_are_not_in_the_library() {
        let (_dir, conn) = test_db();
        seed_beatles_and_miles(&conn);
        add_song(&conn, "/music/never-added.mp3", Some("Beatles demo"), None);
        let help = crate::song_id("/music/rock/help.mp3", 1, 1);
        folder_entries::remove_songs(&conn, &[help]).unwrap();

        let page = search(&conn, &query(ALL_MEDIA, "beatles")).unwrap();

        assert_eq!(paths(&page), ["/music/rock/yesterday.mp3"]);
        assert_eq!(page.total, 1);
        assert_eq!(search(&conn, &query(ALL_MEDIA, "")).unwrap().total, 2);
    }

    #[test]
    fn missing_songs_are_found_and_say_they_are_missing() {
        let (_dir, conn) = test_db();
        seed_beatles_and_miles(&conn);
        set_missing(&conn, &crate::song_id("/music/rock/help.mp3", 1, 1), true).unwrap();

        let page = search(&conn, &query(ALL_MEDIA, "beatles")).unwrap();

        assert_eq!(
            paths(&page),
            ["/music/rock/yesterday.mp3", "/music/rock/help.mp3"]
        );
        let missing: Vec<bool> = page.items.iter().map(|item| item.song.missing).collect();
        assert_eq!(missing, [false, true]);
        assert_eq!(search(&conn, &query(ALL_MEDIA, "")).unwrap().total, 3);
    }

    #[test]
    fn pages_follow_each_other_without_overlap_with_and_without_text() {
        let (_dir, conn) = test_db();
        let song_ids: Vec<String> = (0..10)
            .map(|number| {
                let title = if number % 2 == 0 { "Even" } else { "Odd" };
                add_song(&conn, &format!("/m/{number}.mp3"), Some(title), None)
            })
            .collect();
        enter(&conn, ALL_MEDIA, &song_ids);
        let page = |text: &str, offset, limit| {
            search(
                &conn,
                &SearchQuery {
                    offset,
                    limit,
                    ..query(ALL_MEDIA, text)
                },
            )
            .unwrap()
        };

        let all: Vec<String> = (0..4)
            .flat_map(|index| page("", index * 3, 3).items)
            .map(|item| item.song.path)
            .collect();
        let even: Vec<String> = (0..3)
            .flat_map(|index| page("even", index * 2, 2).items)
            .map(|item| item.song.path)
            .collect();

        let expected_all: Vec<String> = (0..10).map(|number| format!("/m/{number}.mp3")).collect();
        let expected_even: Vec<String> = (0..10)
            .step_by(2)
            .map(|number| format!("/m/{number}.mp3"))
            .collect();
        assert_eq!(all, expected_all);
        assert_eq!(even, expected_even);
        assert_eq!(page("even", 4, 2).total, 5);
        assert!(page("even", 10, 2).items.is_empty());
        assert!(page("", 10, 2).items.is_empty());
        assert!(page("", 0, 0).items.is_empty());
        assert_eq!(page("", 10, 2).total, 10);
    }

    #[test]
    fn the_entry_ids_of_a_range_follow_the_list_with_and_without_text() {
        let (_dir, conn) = test_db();
        let song_ids: Vec<String> = (0..10)
            .map(|number| {
                let title = if number % 2 == 0 { "Even" } else { "Odd" };
                add_song(&conn, &format!("/m/{number}.mp3"), Some(title), None)
            })
            .collect();
        enter(&conn, ALL_MEDIA, &song_ids);
        let all: Vec<i64> = search(&conn, &query(ALL_MEDIA, ""))
            .unwrap()
            .items
            .iter()
            .map(|item| item.entry_id)
            .collect();

        assert_eq!(entry_ids(&conn, ALL_MEDIA, "", false, 0, 10).unwrap(), all);
        assert_eq!(
            entry_ids(&conn, ALL_MEDIA, "  ", false, 3, 4).unwrap(),
            all[3..7]
        );
        assert_eq!(
            entry_ids(&conn, ALL_MEDIA, "", false, 8, 100).unwrap(),
            all[8..]
        );
        assert!(
            entry_ids(&conn, ALL_MEDIA, "", false, 10, 5)
                .unwrap()
                .is_empty()
        );
        assert!(
            entry_ids(&conn, ALL_MEDIA, "", false, 0, 0)
                .unwrap()
                .is_empty()
        );
        let even: Vec<i64> = all.iter().copied().step_by(2).collect();
        assert_eq!(
            entry_ids(&conn, ALL_MEDIA, "even", false, 0, 100).unwrap(),
            even
        );
        assert_eq!(
            entry_ids(&conn, ALL_MEDIA, "EVEN", false, 1, 2).unwrap(),
            even[1..3]
        );
        assert!(
            entry_ids(&conn, ALL_MEDIA, "nothing", false, 0, 100)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn more_entry_ids_than_a_page_come_in_one_answer() {
        let (_dir, conn) = test_db();
        conn.execute(
            "WITH RECURSIVE numbers(number) AS (
                 SELECT 0 UNION ALL SELECT number + 1 FROM numbers WHERE number < ?1 - 1
             )
             INSERT INTO songs (id, path, file_size, file_mtime, added_at)
             SELECT CAST(number AS TEXT), '/m/' || number, 1, 1, 1 FROM numbers",
            [PAGE_SIZE * 3],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO folder_entries (folder_id, song_id, position)
             SELECT 'all-media', id, CAST(id AS INTEGER) FROM songs",
            [],
        )
        .unwrap();

        for text in ["", "m"] {
            let ids = entry_ids(&conn, ALL_MEDIA, text, false, 0, u32::MAX).unwrap();
            assert_eq!(ids.len(), (PAGE_SIZE * 3) as usize, "{text:?}");
        }
    }

    #[test]
    fn a_page_without_text_is_a_range_lookup_on_the_position() {
        let (_dir, conn) = test_db();

        let plan: Vec<String> = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {LIST_PAGE}"))
            .unwrap()
            .query_map(rusqlite::params![ALL_MEDIA, 100_000, PAGE_SIZE], |row| {
                row.get(3)
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();

        assert!(
            plan.iter().any(|step| step.contains(
                "USING INDEX folder_entries_folder_position (folder_id=? AND position>? AND position<?)"
            )),
            "{plan:?}"
        );
        assert!(
            !plan.iter().any(|step| step.contains("TEMP B-TREE")),
            "{plan:?}"
        );
    }

    #[test]
    fn the_total_and_the_page_come_from_one_snapshot() {
        let (dir, mut conn) = test_db();
        seed_beatles_and_miles(&conn);
        let writer = crate::open(&dir.path().join("streamline.db")).unwrap();
        let mut written = false;
        // A write that commits while the search runs, as a batch of adding files does.
        conn.progress_handler(
            1,
            Some(move || {
                if !written {
                    written = true;
                    let late = add_song(&writer, "/music/late.mp3", Some("Late"), None);
                    enter(&writer, ALL_MEDIA, &[late]);
                }
                false
            }),
        )
        .unwrap();

        let page = search(&conn, &query(ALL_MEDIA, "")).unwrap();

        conn.progress_handler(0, None::<fn() -> bool>).unwrap();
        assert_eq!(search(&conn, &query(ALL_MEDIA, "")).unwrap().total, 4);
        assert_eq!(page.items.len(), page.total as usize);
    }

    #[test]
    fn a_page_holds_at_most_the_page_size() {
        let (_dir, conn) = test_db();
        conn.execute(
            "WITH RECURSIVE numbers(number) AS (
                 SELECT 0 UNION ALL SELECT number + 1 FROM numbers WHERE number < ?1 - 1
             )
             INSERT INTO songs (id, path, file_size, file_mtime, added_at)
             SELECT CAST(number AS TEXT), '/m/' || number, 1, 1, 1 FROM numbers",
            [PAGE_SIZE + 5],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO folder_entries (folder_id, song_id, position)
             SELECT 'all-media', id, CAST(id AS INTEGER) FROM songs",
            [],
        )
        .unwrap();

        for text in ["", "m"] {
            let page = search(
                &conn,
                &SearchQuery {
                    limit: PAGE_SIZE + 5,
                    ..query(ALL_MEDIA, text)
                },
            )
            .unwrap();

            assert_eq!(page.items.len(), PAGE_SIZE as usize, "text {text:?}");
            assert_eq!(page.total, PAGE_SIZE + 5, "text {text:?}");
        }
    }

    /// Of a song whose audio the analysis found to stop before its end.
    fn stops_early(conn: &Connection, song_id: &str) {
        let analysis = SongAnalysis {
            duration_sec: Some(1.0),
            loudness_lufs: None,
            true_peak_dbtp: None,
            cue_in_ms: 0,
            cue_out_ms: 1_000,
            has_cover_art: false,
            stops_early: true,
        };
        assert!(set_analysis(conn, song_id, &analysis, 1).unwrap());
    }

    /// A song of each kind, in All media in this order: one that plays, one whose file is missing,
    /// one that doesn't play, one that stops early, and one whose damaged file was replaced.
    fn seed_marks(conn: &Connection) -> Vec<String> {
        let names = ["plays", "missing", "unplayable", "early", "replaced"];
        let song_ids =
            names.map(|name| add_song(conn, &format!("/m/{name}.mp3"), Some(name), Some("Band")));
        enter(conn, ALL_MEDIA, &song_ids);
        set_missing(conn, &song_ids[1], true).unwrap();
        set_analysis_failed(conn, &song_ids[2]).unwrap();
        stops_early(conn, &song_ids[3]);
        conn.execute(
            "UPDATE songs SET analysis_failed_key = 'the id it had' WHERE id = ?1",
            [&song_ids[4]],
        )
        .unwrap();
        song_ids.to_vec()
    }

    fn found(conn: &Connection, query: &SearchQuery) -> (Vec<String>, u32) {
        let page = search(conn, query).unwrap();
        let names = page.items.iter().filter_map(|item| item.song.title.clone());
        (names.collect(), page.total)
    }

    #[test]
    fn only_marked_lists_the_songs_with_a_mark_in_the_order_of_the_list() {
        let (_dir, conn) = test_db();
        let song_ids = seed_marks(&conn);

        assert_eq!(
            found(&conn, &marked(ALL_MEDIA, "")),
            (
                vec!["missing".into(), "unplayable".into(), "early".into()],
                3
            )
        );
        assert_eq!(found(&conn, &query(ALL_MEDIA, "")).1, 5);

        set_missing(&conn, &song_ids[1], false).unwrap();
        set_missing(&conn, &song_ids[0], true).unwrap();

        assert_eq!(
            found(&conn, &marked(ALL_MEDIA, "")),
            (vec!["plays".into(), "unplayable".into(), "early".into()], 3)
        );
    }

    #[test]
    fn a_damaged_song_that_goes_missing_stays_in_the_marked_songs() {
        let (_dir, conn) = test_db();
        let song_ids = seed_marks(&conn);

        set_missing(&conn, &song_ids[2], true).unwrap();
        set_missing(&conn, &song_ids[3], true).unwrap();

        assert_eq!(found(&conn, &marked(ALL_MEDIA, "")).1, 3);
    }

    #[test]
    fn only_marked_looks_in_the_list_it_is_asked_for() {
        let (_dir, conn) = test_db();
        let song_ids = seed_marks(&conn);
        add_folder(&conn, "pop");
        // A song that is in the folder twice shows twice.
        let [plays, missing, early] = [0, 1, 3].map(|index| song_ids[index].clone());
        let entries =
            folder_entries::insert(&conn, "pop", 0, &[&early, &plays, &missing, &early]).unwrap();

        let page = search(&conn, &marked("pop", "")).unwrap();

        let entry_ids: Vec<i64> = page.items.iter().map(|item| item.entry_id).collect();
        assert_eq!(entry_ids, [entries[0], entries[2], entries[3]]);
        assert_eq!(page.total, 3);
        assert_eq!(
            entry_ids,
            super::entry_ids(&conn, "pop", "", true, 0, u32::MAX).unwrap()
        );
    }

    #[test]
    fn a_search_works_inside_the_marked_songs() {
        let (_dir, conn) = test_db();
        seed_marks(&conn);

        assert_eq!(
            found(&conn, &marked(ALL_MEDIA, "band")),
            (
                vec!["missing".into(), "unplayable".into(), "early".into()],
                3
            )
        );
        assert_eq!(
            found(&conn, &marked(ALL_MEDIA, "play")),
            (vec!["unplayable".into()], 1)
        );
        // Too short for the index.
        assert_eq!(
            found(&conn, &marked(ALL_MEDIA, "ly")),
            (vec!["early".into()], 1)
        );
        assert_eq!(found(&conn, &marked(ALL_MEDIA, "plays.mp3")), (vec![], 0));
    }

    #[test]
    fn a_page_of_marked_songs_starts_at_its_offset_among_them() {
        let (_dir, conn) = test_db();
        seed_marks(&conn);
        let every = super::entry_ids(&conn, ALL_MEDIA, "", true, 0, u32::MAX).unwrap();

        let page = search(
            &conn,
            &SearchQuery {
                offset: 1,
                limit: 1,
                ..marked(ALL_MEDIA, "")
            },
        )
        .unwrap();

        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].entry_id, every[1]);
        assert_eq!(page.total, 3);
        assert_eq!(
            super::entry_ids(&conn, ALL_MEDIA, "", true, 1, 5).unwrap(),
            every[1..]
        );
        assert_eq!(
            super::entry_ids(&conn, ALL_MEDIA, "", false, 0, u32::MAX)
                .unwrap()
                .len(),
            5
        );
    }
}
