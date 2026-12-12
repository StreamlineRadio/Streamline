//! Text search over the `songs` table.

use rusqlite::{Connection, ToSql};

use crate::Error;
use crate::songs::{self, Song};

/// The most songs one page holds.
pub const MAX_PAGE_SIZE: u32 = 500;

/// What the results are sorted by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortField {
    Title,
    Artist,
    Album,
    Path,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
    Ascending,
    Descending,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    pub text: String,
    pub sort: SortField,
    pub direction: SortDirection,
    pub offset: u32,
    pub limit: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchPage {
    pub songs: Vec<Song>,
    /// How many songs match, over all pages.
    pub total: u32,
}

/// The songs that contain every whitespace-separated term of the query text in their title,
/// artist, album or path, without the missing ones. Blank text matches every song.
///
/// Matching ignores case for ASCII only, which is as far as SQLite's `LIKE` goes. Songs
/// without the sort field come last, and ties sort by path so pages don't overlap. The total
/// and the page come from one snapshot, so they agree while a scan writes. It can't run inside
/// a transaction.
pub fn search(conn: &Connection, query: &SearchQuery) -> Result<SearchPage, Error> {
    let patterns: Vec<String> = query.text.split_whitespace().map(like_pattern).collect();
    let mut conditions = vec!["missing = 0".to_owned()];
    for number in 1..=patterns.len() {
        let in_any_field = ["title", "artist", "album", "path"]
            .map(|column| format!("{column} LIKE ?{number} ESCAPE '\\'"))
            .join(" OR ");
        conditions.push(format!("({in_any_field})"));
    }
    let filter = conditions.join(" AND ");
    let _snapshot = conn.unchecked_transaction()?;
    let mut parameters: Vec<&dyn ToSql> = patterns.iter().map(|pattern| pattern as _).collect();

    let total = conn.query_row(
        &format!("SELECT COUNT(*) FROM songs WHERE {filter}"),
        parameters.as_slice(),
        |row| row.get(0),
    )?;

    let column = match query.sort {
        SortField::Title => "title",
        SortField::Artist => "artist",
        SortField::Album => "album",
        SortField::Path => "path",
    };
    let direction = match query.direction {
        SortDirection::Ascending => "ASC",
        SortDirection::Descending => "DESC",
    };
    let limit_number = patterns.len() + 1;
    let offset_number = patterns.len() + 2;
    let limit = query.limit.min(MAX_PAGE_SIZE);
    parameters.extend([&limit as &dyn ToSql, &query.offset]);
    let songs = conn
        .prepare(&format!(
            "SELECT * FROM songs WHERE {filter}
             ORDER BY {column} COLLATE NOCASE {direction} NULLS LAST, path
             LIMIT ?{limit_number} OFFSET ?{offset_number}"
        ))?
        .query_map(parameters.as_slice(), songs::from_row)?
        .collect::<Result<_, _>>()?;
    Ok(SearchPage { songs, total })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::songs::mark_missing;
    use crate::test_db;

    fn insert(
        conn: &Connection,
        path: &str,
        title: Option<&str>,
        artist: Option<&str>,
        album: Option<&str>,
    ) {
        songs::upsert(
            conn,
            &Song {
                id: crate::song_id(path, 1, 1),
                path: path.to_string(),
                file_size: 1,
                file_mtime: 1,
                title: title.map(str::to_string),
                artist: artist.map(str::to_string),
                album: album.map(str::to_string),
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
            },
        )
        .unwrap();
    }

    fn query(text: &str) -> SearchQuery {
        SearchQuery {
            text: text.to_string(),
            sort: SortField::Title,
            direction: SortDirection::Ascending,
            offset: 0,
            limit: 100,
        }
    }

    fn sorted(sort: SortField, direction: SortDirection) -> SearchQuery {
        SearchQuery {
            sort,
            direction,
            ..query("")
        }
    }

    fn paths(page: &SearchPage) -> Vec<&str> {
        page.songs.iter().map(|song| song.path.as_str()).collect()
    }

    fn search_paths(conn: &Connection, text: &str) -> Vec<String> {
        let page = search(conn, &query(text)).unwrap();
        paths(&page).into_iter().map(str::to_string).collect()
    }

    fn seed_beatles_and_miles(conn: &Connection) {
        insert(
            conn,
            "/music/rock/help.mp3",
            Some("Help!"),
            Some("The Beatles"),
            Some("Help!"),
        );
        insert(
            conn,
            "/music/rock/yesterday.mp3",
            Some("Yesterday"),
            Some("The Beatles"),
            Some("Help!"),
        );
        insert(
            conn,
            "/music/jazz/so-what.flac",
            Some("So What"),
            Some("Miles Davis"),
            Some("Kind of Blue"),
        );
    }

    #[test]
    fn empty_text_lists_every_song_sorted_by_title() {
        let (_dir, conn) = test_db();
        seed_beatles_and_miles(&conn);

        let page = search(&conn, &query("")).unwrap();

        assert_eq!(
            paths(&page),
            [
                "/music/rock/help.mp3",
                "/music/jazz/so-what.flac",
                "/music/rock/yesterday.mp3"
            ]
        );
        assert_eq!(page.total, 3);
    }

    #[test]
    fn blank_text_is_the_same_as_empty_text() {
        let (_dir, conn) = test_db();
        seed_beatles_and_miles(&conn);

        assert_eq!(
            search(&conn, &query(" \t ")).unwrap(),
            search(&conn, &query("")).unwrap()
        );
    }

    #[test]
    fn text_matches_the_title_artist_album_and_path() {
        let (_dir, conn) = test_db();
        seed_beatles_and_miles(&conn);

        assert_eq!(
            search_paths(&conn, "yesterday"),
            ["/music/rock/yesterday.mp3"]
        );
        assert_eq!(search_paths(&conn, "davis"), ["/music/jazz/so-what.flac"]);
        assert_eq!(search_paths(&conn, "kind of"), ["/music/jazz/so-what.flac"]);
        assert_eq!(
            search_paths(&conn, "so-what.fl"),
            ["/music/jazz/so-what.flac"]
        );
        assert_eq!(search_paths(&conn, "ssic"), Vec::<String>::new());
    }

    #[test]
    fn matching_ignores_case() {
        let (_dir, conn) = test_db();
        seed_beatles_and_miles(&conn);

        assert_eq!(
            search_paths(&conn, "BEATLES"),
            ["/music/rock/help.mp3", "/music/rock/yesterday.mp3"]
        );
    }

    #[test]
    fn every_term_must_match_in_some_field() {
        let (_dir, conn) = test_db();
        seed_beatles_and_miles(&conn);

        assert_eq!(
            search_paths(&conn, "beatles yesterday"),
            ["/music/rock/yesterday.mp3"]
        );
        assert_eq!(
            search_paths(&conn, "  beatles   yesterday  "),
            ["/music/rock/yesterday.mp3"]
        );
        // "Help!" is the title of one song and the album of both.
        assert_eq!(
            search_paths(&conn, "help beatles"),
            ["/music/rock/help.mp3", "/music/rock/yesterday.mp3"]
        );
        assert!(search_paths(&conn, "beatles davis").is_empty());
    }

    #[test]
    fn wildcards_and_escapes_in_the_text_match_literally() {
        let (_dir, conn) = test_db();
        insert(&conn, "/m/1.mp3", Some("100% Pure"), None, None);
        insert(&conn, "/m/2.mp3", Some("100 Pure"), None, None);
        insert(&conn, "/m/3.mp3", Some("a_b"), None, None);
        insert(&conn, "/m/4.mp3", Some("axb"), None, None);
        insert(&conn, "/m/5.mp3", Some(r"back\slash"), None, None);
        insert(&conn, "/m/6.mp3", Some("backslash"), None, None);

        assert_eq!(search_paths(&conn, "100%"), ["/m/1.mp3"]);
        assert_eq!(search_paths(&conn, "a_b"), ["/m/3.mp3"]);
        assert_eq!(search_paths(&conn, r"k\s"), ["/m/5.mp3"]);
    }

    #[test]
    fn missing_songs_are_not_found() {
        let (_dir, conn) = test_db();
        seed_beatles_and_miles(&conn);
        mark_missing(&conn, "/music/rock/help.mp3").unwrap();

        let page = search(&conn, &query("beatles")).unwrap();

        assert_eq!(paths(&page), ["/music/rock/yesterday.mp3"]);
        assert_eq!(page.total, 1);
        assert_eq!(search(&conn, &query("")).unwrap().total, 2);
    }

    #[test]
    fn results_sort_by_each_field_in_both_directions() {
        let (_dir, conn) = test_db();
        insert(&conn, "/m/c.mp3", Some("A"), Some("Z"), Some("M"));
        insert(&conn, "/m/a.mp3", Some("B"), Some("Y"), Some("X"));
        insert(&conn, "/m/b.mp3", Some("C"), Some("X"), Some("N"));
        let order = |sort, direction| {
            let page = search(&conn, &sorted(sort, direction)).unwrap();
            paths(&page)
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>()
        };

        use SortDirection::{Ascending, Descending};
        use SortField::{Album, Artist, Path, Title};
        assert_eq!(
            order(Title, Ascending),
            ["/m/c.mp3", "/m/a.mp3", "/m/b.mp3"]
        );
        assert_eq!(
            order(Title, Descending),
            ["/m/b.mp3", "/m/a.mp3", "/m/c.mp3"]
        );
        assert_eq!(
            order(Artist, Ascending),
            ["/m/b.mp3", "/m/a.mp3", "/m/c.mp3"]
        );
        assert_eq!(
            order(Artist, Descending),
            ["/m/c.mp3", "/m/a.mp3", "/m/b.mp3"]
        );
        assert_eq!(
            order(Album, Ascending),
            ["/m/c.mp3", "/m/b.mp3", "/m/a.mp3"]
        );
        assert_eq!(
            order(Album, Descending),
            ["/m/a.mp3", "/m/b.mp3", "/m/c.mp3"]
        );
        assert_eq!(order(Path, Ascending), ["/m/a.mp3", "/m/b.mp3", "/m/c.mp3"]);
        assert_eq!(
            order(Path, Descending),
            ["/m/c.mp3", "/m/b.mp3", "/m/a.mp3"]
        );
    }

    #[test]
    fn sorting_ignores_case_and_puts_songs_without_the_field_last() {
        let (_dir, conn) = test_db();
        insert(&conn, "/m/1.mp3", Some("banana"), None, None);
        insert(&conn, "/m/2.mp3", Some("Apple"), None, None);
        insert(&conn, "/m/3.mp3", None, None, None);
        insert(&conn, "/m/4.mp3", Some("cherry"), None, None);

        let ascending = search(&conn, &sorted(SortField::Title, SortDirection::Ascending)).unwrap();
        let descending =
            search(&conn, &sorted(SortField::Title, SortDirection::Descending)).unwrap();

        assert_eq!(
            paths(&ascending),
            ["/m/2.mp3", "/m/1.mp3", "/m/4.mp3", "/m/3.mp3"]
        );
        assert_eq!(
            paths(&descending),
            ["/m/4.mp3", "/m/1.mp3", "/m/2.mp3", "/m/3.mp3"]
        );
    }

    #[test]
    fn songs_with_equal_values_sort_by_path_in_both_directions() {
        let (_dir, conn) = test_db();
        insert(&conn, "/m/b.mp3", None, Some("Same"), None);
        insert(&conn, "/m/c.mp3", None, Some("Same"), None);
        insert(&conn, "/m/a.mp3", None, Some("Same"), None);

        for direction in [SortDirection::Ascending, SortDirection::Descending] {
            let page = search(&conn, &sorted(SortField::Artist, direction)).unwrap();
            assert_eq!(paths(&page), ["/m/a.mp3", "/m/b.mp3", "/m/c.mp3"]);
        }
    }

    #[test]
    fn a_page_is_a_slice_of_the_matches_and_the_total_counts_all_of_them() {
        let (_dir, conn) = test_db();
        for number in 1..=5 {
            insert(&conn, &format!("/m/{number}.mp3"), Some("Song"), None, None);
        }
        insert(&conn, "/m/other.mp3", Some("Other"), None, None);
        let page = |offset, limit| {
            search(
                &conn,
                &SearchQuery {
                    offset,
                    limit,
                    ..query("song")
                },
            )
            .unwrap()
        };

        let middle = page(1, 2);
        assert_eq!(paths(&middle), ["/m/2.mp3", "/m/3.mp3"]);
        assert_eq!(middle.total, 5);
        let last = page(4, 2);
        assert_eq!(paths(&last), ["/m/5.mp3"]);
        let past_the_end = page(10, 2);
        assert!(past_the_end.songs.is_empty());
        assert_eq!(past_the_end.total, 5);
        assert!(page(0, 0).songs.is_empty());
    }

    #[test]
    fn the_total_and_the_page_come_from_one_snapshot() {
        let (dir, mut conn) = test_db();
        seed_beatles_and_miles(&conn);
        let writer = crate::open(&dir.path().join("streamline.db")).unwrap();
        let mut written = false;
        // A write that commits while the search runs, as a scan's batch does.
        conn.progress_handler(
            1,
            Some(move || {
                if !written {
                    written = true;
                    insert(&writer, "/music/late.mp3", Some("Late"), None, None);
                }
                false
            }),
        )
        .unwrap();

        let page = search(&conn, &query("")).unwrap();

        conn.progress_handler(0, None::<fn() -> bool>).unwrap();
        assert_eq!(search(&conn, &query("")).unwrap().total, 4);
        assert_eq!(page.songs.len(), page.total as usize);
    }

    #[test]
    fn a_page_holds_at_most_the_max_page_size() {
        let (_dir, conn) = test_db();
        conn.execute(
            "WITH RECURSIVE numbers(number) AS (
                 SELECT 1 UNION ALL SELECT number + 1 FROM numbers WHERE number < ?1
             )
             INSERT INTO songs (id, path, file_size, file_mtime, added_at)
             SELECT CAST(number AS TEXT), '/m/' || number, 1, 1, 1 FROM numbers",
            [MAX_PAGE_SIZE + 5],
        )
        .unwrap();

        let page = search(
            &conn,
            &SearchQuery {
                limit: MAX_PAGE_SIZE + 5,
                ..query("")
            },
        )
        .unwrap();

        assert_eq!(page.songs.len(), MAX_PAGE_SIZE as usize);
        assert_eq!(page.total, MAX_PAGE_SIZE + 5);
    }
}
