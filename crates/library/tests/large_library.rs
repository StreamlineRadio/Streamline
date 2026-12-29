//! The library at the size it must handle: 100,000 items. Run it by hand in a release build:
//!
//! ```sh
//! cargo test --release -p streamline-library --test large_library -- --ignored --nocapture
//! ```
//!
//! It isn't a CI check, because shared runners are too uneven for time limits.

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use streamline_core::pool::BackgroundPool;
use streamline_core::store::{QUEUE_CAPACITY, Store, StoreMessage, Subscription};
use streamline_db::Writer;
use streamline_db::folder_entries::{SortDirection, SortField};
use streamline_db::folders::ALL_MEDIA;
use streamline_library::{
    ImportRequest, LIBRARY_INSTANCE, Library, PAGE_SIZE, PickedPath, ReadGate, SearchQuery,
};

const SIZE: u32 = 100_000;

/// Songs `s0` up to `s100199`, of which the first 100,000 are in All media in number order. The
/// titles are the numbers shuffled, so a sort moves nearly every item.
const SEED: &str = "
    WITH RECURSIVE numbers (number) AS (
        SELECT 0 UNION ALL SELECT number + 1 FROM numbers WHERE number < 100199
    )
    INSERT INTO songs (id, path, file_size, file_mtime, title, artist, album, duration_sec, added_at)
    SELECT 's' || number, '/music/' || number || '.mp3', 1, 1,
        'Song ' || (number * 7919 % 100000), 'Artist ' || (number % 1000),
        'Album ' || (number % 5000), number * 31 % 600, number
    FROM numbers;
    INSERT INTO folder_entries (folder_id, song_id, position)
    SELECT 'all-media', id, CAST(substr(id, 2) AS INTEGER) FROM songs
    WHERE CAST(substr(id, 2) AS INTEGER) < 100000;
";

fn timed<T>(what: &str, limit: Duration, run: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let value = run();
    let took = start.elapsed();
    println!(
        "{what}: {:.1} ms (limit {} ms)",
        took.as_secs_f64() * 1000.0,
        limit.as_millis()
    );
    assert!(took <= limit, "{what} took {took:?}, over {limit:?}");
    value
}

fn query(text: &str, offset: u32) -> SearchQuery {
    SearchQuery {
        folder_id: ALL_MEDIA.to_owned(),
        text: text.to_owned(),
        offset,
        limit: PAGE_SIZE,
    }
}

#[test]
#[ignore = "measures speed; run it by hand in a release build"]
fn a_library_of_100_000_items_stays_within_its_time_limits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("streamline.db");
    let seeded = streamline_db::open(&path).unwrap();
    seeded.execute_batch(SEED).unwrap();
    let store = Arc::new(Store::new(1));
    let library = Library::new(
        streamline_db::open(&path).unwrap(),
        Arc::new(Writer::spawn(seeded)),
        Arc::clone(&store),
        BackgroundPool::new(),
        Arc::new(ReadGate::new()),
    );
    library.publish().unwrap();
    let page_limit = Duration::from_millis(20);

    for (place, offset) in [("top", 0), ("middle", SIZE / 2), ("end", SIZE - PAGE_SIZE)] {
        for _ in 0..3 {
            let page = timed(&format!("a page of 200 at the {place}"), page_limit, || {
                library.page(&query("", offset)).unwrap()
            });
            assert_eq!(page.items.len(), PAGE_SIZE as usize);
            assert_eq!(page.items[0].position, i64::from(offset));
        }
    }

    let search_limit = Duration::from_millis(300);
    let indexed_search_limit = Duration::from_millis(20);
    let some = timed(
        "search, count and first page, some matches",
        indexed_search_limit,
        || library.page(&query("4242", 0)).unwrap(),
    );
    println!("  ({} matches)", some.total);
    assert!(some.total > 0 && some.total < SIZE);
    let none = timed(
        "search, count and first page, no match",
        indexed_search_limit,
        || library.page(&query("nothing", 0)).unwrap(),
    );
    assert_eq!(none.total, 0);
    let too_short_for_the_index = timed(
        "search, count and first page, two characters without a match",
        search_limit,
        || library.page(&query("zq", 0)).unwrap(),
    );
    assert_eq!(too_short_for_the_index.total, 0);
    let every = timed(
        "search, count and first page, every item",
        search_limit,
        || library.page(&query("song", 0)).unwrap(),
    );
    assert_eq!(every.total, SIZE);

    let sort_limit = Duration::from_secs(1);
    for (field, name) in [(SortField::Title, "title"), (SortField::Length, "length")] {
        timed(&format!("sort all by {name}"), sort_limit, || {
            library
                .sort(ALL_MEDIA, field, SortDirection::Descending)
                .unwrap()
        });
    }
    timed("undo the sort", sort_limit, || {
        library.undo_sort(ALL_MEDIA).unwrap()
    });

    let folder = |name: &str| library.create_folder(None, name).unwrap();
    let (pop, rock) = (folder("Pop"), folder("Rock"));
    let order = |folder_id: &str| library.entry_ids(folder_id, "", 0, u32::MAX).unwrap();
    // Moving items writes the place of about every item, as a sort does, so it has the same limit.
    let change_and_undo = |what: &str, change: &dyn Fn()| {
        let before = [ALL_MEDIA, &pop, &rock].map(order);
        timed(what, sort_limit, change);
        assert_ne!([ALL_MEDIA, &pop, &rock].map(order), before);
        let undone = timed("  and undo it", sort_limit, || {
            library.undo_songs().unwrap()
        });
        assert_eq!(undone.missing, 0);
        assert_eq!([ALL_MEDIA, &pop, &rock].map(order), before);
    };
    // Every 20th, so no two are next to each other.
    let some: Vec<i64> = order(ALL_MEDIA).into_iter().step_by(20).collect();
    assert_eq!(some.len(), 5_000);
    let send = |from: &str, entry_ids: &[i64], to: &str, line| {
        library.move_entries(from, entry_ids, to, line).unwrap();
    };
    change_and_undo("move 5,000 items within the library", &|| {
        send(ALL_MEDIA, &some, ALL_MEDIA, i64::from(SIZE / 2));
    });
    change_and_undo("add 5,000 items to a folder", &|| {
        send(ALL_MEDIA, &some, &pop, 0);
    });
    send(ALL_MEDIA, &order(ALL_MEDIA)[..10_000], &pop, 0);
    send(ALL_MEDIA, &order(ALL_MEDIA)[..10_000], &rock, 0);
    let half: Vec<i64> = order(&pop).into_iter().step_by(2).collect();
    change_and_undo("move 5,000 items of a folder of 10,000", &|| {
        send(&pop, &half, &pop, 0);
    });
    change_and_undo("move 5,000 items to another folder", &|| {
        send(&pop, &half, &rock, 5_000);
    });
    change_and_undo("remove 5,000 items from a folder", &|| {
        library.remove_entries(&pop, &half).unwrap();
    });

    let last = library.page(&query("", SIZE - 1)).unwrap().items[0].entry_id;
    let moved = timed(
        "move the last item to the top",
        Duration::from_millis(300),
        || {
            library
                .move_entries(ALL_MEDIA, &[last], ALL_MEDIA, 0)
                .unwrap()
        },
    );
    assert_eq!(moved, [last]);
    assert_eq!(library.page(&query("", 0)).unwrap().items[0].entry_id, last);

    let batch: Vec<String> = (SIZE..SIZE + 200)
        .map(|number| format!("s{number}"))
        .collect();
    let added = timed(
        "add a batch of 200 at the top",
        Duration::from_millis(500),
        || library.add_entries(ALL_MEDIA, 0, &batch).unwrap(),
    );
    assert_eq!(added.len(), 200);
    assert_eq!(library.page(&query("", 0)).unwrap().total, SIZE + 200);

    let most_at_once: Vec<String> = (0..1_000).map(|number| format!("s{number}")).collect();
    timed(
        "remove 1,000 items, the most that a module can at once",
        sort_limit,
        || library.remove_from_library(&most_at_once).unwrap(),
    );
    let left = library.page(&query("", 0)).unwrap().total;
    assert_eq!(left, SIZE + 200 - 1_000);

    let music = dir.path().join("music");
    fs::create_dir(&music).unwrap();
    for number in 0..200 {
        fs::write(music.join(format!("{number:03}.mp3")), b"audio").unwrap();
    }
    let top = library.page(&query("", 0)).unwrap().items[0].entry_id;
    let subscription = store.subscribe(QUEUE_CAPACITY);
    timed(
        "add 200 files from disk at the top, from the click until they are in",
        Duration::from_millis(500),
        || {
            library
                .import(ImportRequest {
                    by_module: false,
                    target_folder_id: ALL_MEDIA.to_owned(),
                    before_entry_id: Some(top),
                    keep_subfolders: false,
                    as_folders: false,
                    folder_line: None,
                    paths: vec![PickedPath {
                        path: music.to_str().unwrap().to_owned(),
                        choice: None,
                    }],
                })
                .unwrap();
            wait_until_imports_done(&subscription);
        },
    );
    let below = library.page(&query("", 200)).unwrap();
    assert_eq!(below.total, left + 200);
    assert_eq!(below.items[0].entry_id, top);
}

#[test]
#[ignore = "measures speed; run it by hand in a release build"]
fn an_add_of_100_000_files_is_undone_within_its_time_limits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("streamline.db");
    let seeded = streamline_db::open(&path).unwrap();
    seeded.execute_batch(SEED).unwrap();
    let store = Arc::new(Store::new(1));
    let writer = Arc::new(Writer::spawn(seeded));
    let library = Library::new(
        streamline_db::open(&path).unwrap(),
        Arc::clone(&writer),
        Arc::clone(&store),
        BackgroundPool::new(),
        Arc::new(ReadGate::new()),
    );
    library.publish().unwrap();
    let music = dir.path().join("music");
    for number in 0..SIZE {
        let folder = music.join(format!("{:03}", number / 1_000));
        if number % 1_000 == 0 {
            fs::create_dir_all(&folder).unwrap();
        }
        fs::write(folder.join(format!("{number:06}.mp3")), b"audio").unwrap();
    }
    let pop = library.create_folder(None, "Pop").unwrap();
    let order = |folder_id: &str| library.entry_ids(folder_id, "", 0, u32::MAX).unwrap();
    let before = order(ALL_MEDIA);

    for (what, target_folder_id, before_entry_id, keep_subfolders) in [
        ("a folder", &pop, None, false),
        ("100 new folders in it", &pop, None, true),
        (
            "the top of the library",
            &ALL_MEDIA.to_owned(),
            Some(before[0]),
            false,
        ),
    ] {
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let started = Instant::now();
        library
            .import(ImportRequest {
                by_module: false,
                target_folder_id: target_folder_id.clone(),
                before_entry_id,
                keep_subfolders,
                as_folders: false,
                folder_line: None,
                paths: vec![PickedPath {
                    path: music.to_str().unwrap().to_owned(),
                    choice: None,
                }],
            })
            .unwrap();
        wait_until_imports_done(&subscription);
        println!("add 100,000 files to {what}: {:.1?}", started.elapsed());
        assert_eq!(order(ALL_MEDIA).len(), 2 * before.len());

        let undone = AtomicBool::new(false);
        let (took, longest_wait) = thread::scope(|scope| {
            let others = scope.spawn(|| {
                let mut longest = Duration::ZERO;
                while !undone.load(Ordering::SeqCst) {
                    let asked = Instant::now();
                    writer
                        .write(|_| Ok(()))
                        .unwrap()
                        .blocking_recv()
                        .unwrap()
                        .unwrap();
                    longest = longest.max(asked.elapsed());
                    thread::sleep(Duration::from_millis(1));
                }
                longest
            });
            let started = Instant::now();
            let undoing = library.undo_songs();
            let took = started.elapsed();
            undone.store(true, Ordering::SeqCst);
            undoing.unwrap();
            (took, others.join().unwrap())
        });
        println!("  and undo it: {took:.1?} (another write waited {longest_wait:.1?} at most)");
        assert!(took < Duration::from_secs(15));
        assert!(longest_wait < Duration::from_millis(500));
        assert_eq!(order(ALL_MEDIA), before);
        assert_eq!(order(&pop), Vec::<i64>::new());
    }
}

/// Waits until the list of adds in the store was not empty and then is.
fn wait_until_imports_done(subscription: &Subscription) {
    let mut seen = false;
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(async {
            loop {
                for message in subscription.messages().await {
                    if let StoreMessage::Patch {
                        instance, changes, ..
                    } = message
                        && instance == LIBRARY_INSTANCE
                        && let Some(Value::Array(imports)) = changes.get("imports")
                    {
                        if !imports.is_empty() {
                            seen = true;
                        } else if seen {
                            return;
                        }
                    }
                }
            }
        });
}
