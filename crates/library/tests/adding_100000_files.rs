//! Adding 100,000 files while a deck plays, with the parts of the app that run then: the importer
//! and the writer, the analysis pass, the engine on the null backend, the Library window that lists
//! again after every batch, and a user who goes on working. It prints what that costs.
//!
//! Run it by hand, in a release build, on a machine that does nothing else. `ADDING_DIR` is a folder
//! on disk, and `ADDING_SONGS` a folder with songs of every format. The files are copies of those
//! songs, each with tags of its own, so a few hundred songs of 8 seconds keep them under 30 GB:
//! `ffmpeg -ss 30 -t 8 -i song.mp3 -map 0 -c copy short.mp3` cuts one.
//!
//! ```sh
//! cargo test --release -p streamline-library --test adding_100000_files -- --ignored --nocapture make_the_files
//! cargo test --release -p streamline-library --test adding_100000_files -- --ignored --nocapture a_deck_plays_on
//! cargo test --release -p streamline-library --test adding_100000_files -- --ignored --nocapture at_the_top
//! cargo test --release -p streamline-library --test adding_100000_files -- --ignored --nocapture an_add_stops
//! ```
//!
//! `ADDING_FILES=10000` adds fewer of them, and `ADDING_KEEP_SUBFOLDERS=1` makes folders of their
//! folders. For files that the system has not in memory, take them out of it first:
//! `find "$ADDING_DIR/files" -type f -exec dd if={} iflag=nocache count=0 status=none \;`
//!
//! It isn't a CI check, because shared runners are too uneven for time limits.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use lofty::config::WriteOptions;
use lofty::file::TaggedFileExt;
use lofty::tag::{Accessor, TagExt};
use rand::Rng;
use serde_json::Value;
use streamline_audio::backend::Backend;
use streamline_audio::clock::ClockState;
use streamline_audio::engine::{Clock, Engine};
use streamline_audio::fan_out::FanOut;
use streamline_audio::graph::GraphBuilder;
use streamline_audio::master::{MasterHandle, add_master_bus};
use streamline_audio::player::PlayerHandle;
use streamline_audio::{BLOCK_FRAMES, SAMPLE_RATE};
use streamline_core::layouts::{Layouts, SAVE_DEBOUNCE};
use streamline_core::pool::{BackgroundPool, tokio_runtime};
use streamline_core::store::{QUEUE_CAPACITY, Store, StoreMessage};
use streamline_db::folders::ALL_MEDIA;
use streamline_db::{Connection, Writer, songs};
use streamline_library::{
    AnalysisPass, ImportRequest, LIBRARY_INSTANCE, Library, PAGE_SIZE, PickedPath, ReadGate,
    SearchQuery, read_page,
};
use streamline_media::{Deck, DeckEvent};
use tempfile::TempDir;

/// The files of a picked folder: 100 artists with 10 albums of 10 songs.
const FILES_PER_FOLDER: usize = 10_000;
const WAIT: Duration = Duration::from_secs(60);
const SAMPLE_PAUSE: Duration = Duration::from_millis(50);

fn folder_from(variable: &str) -> PathBuf {
    let folder = env::var_os(variable).unwrap_or_else(|| panic!("set {variable} to a folder"));
    fs::canonicalize(folder).unwrap()
}

fn file_count() -> usize {
    env::var("ADDING_FILES").map_or(100_000, |count| count.parse().unwrap())
}

fn files_in(folder: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    files.sort();
    files
}

#[test]
#[ignore = "writes up to 30 GB; run it by hand"]
fn make_the_files() {
    let songs = files_in(&folder_from("ADDING_SONGS"));
    let files = folder_from("ADDING_DIR").join("files");
    for number in 0..file_count() {
        let song = &songs[number % songs.len()];
        let folder = files.join(format!(
            "Crate {}/Artist {}/Album {}",
            number / FILES_PER_FOLDER + 1,
            number % FILES_PER_FOLDER / 100 + 1,
            number % 100 / 10 + 1
        ));
        fs::create_dir_all(&folder).unwrap();
        let extension = song.extension().unwrap().to_str().unwrap();
        let file = folder.join(format!("{} Song {number}.{extension}", number % 10 + 1));
        fs::copy(song, &file).unwrap();
        let mut tagged = lofty::read_from_path(&file).unwrap();
        let tag = tagged.primary_tag_mut().unwrap();
        let title = tag
            .title()
            .map_or_else(String::new, |title| title.into_owned());
        tag.set_title(format!("{title} {number}"));
        tag.set_album(format!("Album {}", number / 10));
        tag.save_to_path(&file, WriteOptions::default()).unwrap();
    }
}

/// How late the render thread wakes for its blocks.
#[derive(Default)]
struct Lateness {
    worst_nanos: AtomicU64,
}

struct WatchedClock<C> {
    clock: C,
    started: Option<Instant>,
    blocks: u64,
    lateness: Arc<Lateness>,
}

impl<C: Clock> Clock for WatchedClock<C> {
    fn wait(&mut self) -> u32 {
        let due = self.clock.wait();
        let now = Instant::now();
        let started = *self.started.get_or_insert(now);
        let due_at = started
            + Duration::from_nanos(
                self.blocks * BLOCK_FRAMES as u64 * 1_000_000_000 / u64::from(SAMPLE_RATE),
            );
        let late = now.saturating_duration_since(due_at).as_nanos() as u64;
        self.lateness.worst_nanos.fetch_max(late, Ordering::Relaxed);
        self.blocks += u64::from(due);
        due
    }
}

struct TestDeck {
    deck: Deck,
    player: PlayerHandle,
}

/// The engine with its two decks.
struct Sound {
    // Dropped in this order: the engine stops before what it renders from goes away.
    engine: Engine,
    _fan_out: FanOut,
    lateness: Arc<Lateness>,
    /// Plays one song after the other.
    on_air: TestDeck,
    /// The songs that the user loads go here.
    next: TestDeck,
}

/// The other parts of the app, wired as the app wires them.
struct App {
    analysis_pass: Option<AnalysisPass>,
    library: Library,
    layouts: Layouts,
    pool: BackgroundPool,
    store: Arc<Store>,
    writer: Arc<Writer>,
    read_gate: Arc<ReadGate>,
    _runtime: tokio::runtime::Runtime,
    data: TempDir,
}

impl App {
    fn start() -> Self {
        let data = tempfile::tempdir_in(folder_from("ADDING_DIR")).unwrap();
        let open = || streamline_db::open(&database(&data)).unwrap();
        let runtime = tokio_runtime().unwrap();
        let writer = Arc::new(Writer::spawn(open()));
        let store = Arc::new(Store::new(1));
        let pool = BackgroundPool::new();
        let read_gate = Arc::new(ReadGate::new());
        let handle = runtime.handle().clone();
        let layouts = Layouts::open(Arc::clone(&writer), open(), handle, SAVE_DEBOUNCE).unwrap();
        layouts.create_first_run_layout("Layout").unwrap();
        let library = Library::new(
            open(),
            Arc::clone(&writer),
            Arc::clone(&store),
            pool.clone(),
            Arc::clone(&read_gate),
        );
        library.publish().unwrap();
        let analysis_pass = AnalysisPass::new(&library, open(), data.path().join("cache"));
        analysis_pass.start();
        Self {
            analysis_pass: Some(analysis_pass),
            library,
            layouts,
            pool,
            store,
            writer,
            read_gate,
            _runtime: runtime,
            data,
        }
    }

    fn start_sound(&self) -> Sound {
        let new_deck = || {
            let (deck, output) = Deck::new(Arc::clone(&self.read_gate)).unwrap();
            TestDeck {
                deck,
                player: PlayerHandle::new(output),
            }
        };
        let (on_air, next) = (new_deck(), new_deck());
        let mut builder = GraphBuilder::new();
        let bus = add_master_bus(&mut builder, &MasterHandle::default());
        for deck in [&on_air, &next] {
            let node = builder.add(deck.player.node());
            builder.connect(node, bus.input);
        }
        let (fan_out, levels) = FanOut::start(|_| {}).unwrap();
        let lateness = Arc::new(Lateness::default());
        let clock = WatchedClock {
            clock: Backend::Null.clock(ClockState::new()),
            started: None,
            blocks: 0,
            lateness: Arc::clone(&lateness),
        };
        let graph = builder.compile(bus.output).unwrap();
        let engine = Engine::start_without_output_ring(graph, clock, levels).unwrap();
        Sound {
            engine,
            _fan_out: fan_out,
            lateness,
            on_air,
            next,
        }
    }

    fn open_database(&self) -> Connection {
        streamline_db::open(&database(&self.data)).unwrap()
    }

    /// Adds the first `ADDING_FILES` files, in the order of their folders.
    fn add_files(&self, before_entry_id: Option<i64>) -> i64 {
        let folders = file_count() / FILES_PER_FOLDER;
        let files = folder_from("ADDING_DIR").join("files");
        self.library
            .import(ImportRequest {
                by_module: false,
                target_folder_id: ALL_MEDIA.to_owned(),
                before_entry_id,
                keep_subfolders: env::var_os("ADDING_KEEP_SUBFOLDERS").is_some(),
                as_folders: false,
                folder_line: None,
                paths: (1..=folders)
                    .map(|number| PickedPath {
                        path: files
                            .join(format!("Crate {number}"))
                            .to_str()
                            .unwrap()
                            .to_owned(),
                        choice: None,
                    })
                    .collect(),
            })
            .unwrap()
    }
}

fn database(data: &TempDir) -> PathBuf {
    data.path().join("streamline.db")
}

fn page_query(text: &str, offset: u32) -> SearchQuery {
    SearchQuery {
        folder_id: ALL_MEDIA.to_owned(),
        text: text.to_owned(),
        offset,
        limit: PAGE_SIZE,
        only_marked: false,
    }
}

/// The app's own view of the process, which Linux gives in files.
#[derive(Clone, Copy, Default)]
struct Resources {
    /// In KiB, without the files that are mapped.
    memory: u64,
    threads: u64,
    open_files: u64,
    wal_bytes: u64,
}

impl Resources {
    fn now(data: &Path) -> Self {
        let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
        let field = |name: &str| -> u64 {
            let line = status.lines().find(|line| line.starts_with(name));
            line.and_then(|line| line.split_whitespace().nth(1)?.parse().ok())
                .unwrap_or(0)
        };
        Self {
            memory: field("RssAnon"),
            threads: field("Threads"),
            open_files: fs::read_dir("/proc/self/fd").map_or(0, |files| files.count() as u64),
            wal_bytes: fs::metadata(data.join("streamline.db-wal")).map_or(0, |wal| wal.len()),
        }
    }

    fn most(self, other: Self) -> Self {
        Self {
            memory: self.memory.max(other.memory),
            threads: self.threads.max(other.threads),
            open_files: self.open_files.max(other.open_files),
            wal_bytes: self.wal_bytes.max(other.wal_bytes),
        }
    }

    fn print(self, when: &str) {
        println!(
            "{when}: {} MB of memory, {} threads, {} open files, a WAL of {} MB",
            self.memory / 1024,
            self.threads,
            self.open_files,
            self.wal_bytes / 1_000_000
        );
    }
}

/// The time that the processor spent on the threads of the app that live now, by the first 15
/// characters of their names.
fn processor_time() -> BTreeMap<String, Duration> {
    let mut times = BTreeMap::new();
    for task in fs::read_dir("/proc/self/task").into_iter().flatten() {
        let task = task.unwrap().path();
        let name = fs::read_to_string(task.join("comm")).unwrap_or_default();
        let statistics = fs::read_to_string(task.join("schedstat")).unwrap_or_default();
        let nanos = statistics
            .split(' ')
            .next()
            .and_then(|nanos| nanos.parse().ok());
        if let Some(nanos) = nanos
            && (name.starts_with("streamline") || name.starts_with("db-writer"))
        {
            *times.entry(name.trim().to_owned()).or_default() += Duration::from_nanos(nanos);
        }
    }
    times
}

/// The bytes that the process had the disk write.
fn written_bytes() -> u64 {
    let counters = fs::read_to_string("/proc/self/io").unwrap_or_default();
    let line = counters
        .lines()
        .find_map(|line| line.strip_prefix("write_bytes: "));
    line.and_then(|bytes| bytes.parse().ok()).unwrap_or(0)
}

/// How long the user waited for each thing, by what it was.
#[derive(Default)]
struct Waits(Mutex<BTreeMap<&'static str, Vec<Duration>>>);

impl Waits {
    fn timed<T>(&self, what: &'static str, run: impl FnOnce() -> T) -> T {
        let started = Instant::now();
        let value = run();
        self.add(what, started.elapsed());
        value
    }

    fn add(&self, what: &'static str, took: Duration) {
        self.0.lock().unwrap().entry(what).or_default().push(took);
    }

    fn print(&self) {
        for (what, times) in self.0.lock().unwrap().iter_mut() {
            times.sort();
            let at = |share: f64| {
                times[((times.len() - 1) as f64 * share).round() as usize].as_secs_f64() * 1_000.0
            };
            println!(
                "  {what}: median {:.1} ms, p99 {:.1} ms, worst {:.1} ms ({} times)",
                at(0.5),
                at(0.99),
                at(1.0),
                times.len()
            );
        }
    }
}

/// How far an add is, as the store says.
#[derive(Default)]
struct Progress {
    /// Since the start: when the files were counted, and when each 10,000 were in.
    counted: Option<Duration>,
    steps: Vec<Duration>,
    done: usize,
    finished: Option<Duration>,
    /// What the store sent to the window, as JSON.
    sent_bytes: usize,
}

/// The Library window: lists again when the revision changed, as often as it gets an answer.
fn follow_as_the_window(
    app: &App,
    subscription: &streamline_core::store::Subscription,
    started: Instant,
    progress: &Mutex<Progress>,
    waits: &Waits,
    stop: &AtomicBool,
) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    while !stop.load(Ordering::Relaxed) {
        let messages = runtime.block_on(async {
            tokio::time::timeout(SAMPLE_PAUSE, subscription.messages())
                .await
                .unwrap_or_default()
        });
        let mut lists_again = false;
        for message in &messages {
            let mut progress = progress.lock().unwrap();
            progress.sent_bytes += serde_json::to_string(message).unwrap().len();
            let StoreMessage::Patch {
                instance, changes, ..
            } = message
            else {
                continue;
            };
            if instance != LIBRARY_INSTANCE {
                continue;
            }
            lists_again |= changes.contains_key("revision");
            let Some(Value::Array(imports)) = changes.get("imports") else {
                continue;
            };
            let now = started.elapsed();
            match imports.first() {
                Some(import) if import["total"].is_u64() => {
                    progress.counted.get_or_insert(now);
                    progress.done = import["done"].as_u64().unwrap() as usize;
                    while progress.done >= (progress.steps.len() + 1) * 10_000 {
                        progress.steps.push(now);
                    }
                }
                None if progress.counted.is_some() => {
                    progress.finished.get_or_insert(now);
                }
                _ => {}
            }
        }
        if lists_again {
            waits.timed("the window lists again", || {
                app.library.page(&page_query("", 0)).unwrap()
            });
        }
    }
}

/// Plays the songs in turn on the deck that is on air.
fn play_on(deck: &mut TestDeck, songs: &[PathBuf], stop: &AtomicBool) {
    let mut songs = songs.iter().cycle();
    let mut ended = deck.player.ended();
    deck.deck.load(songs.next().unwrap());
    while !stop.load(Ordering::Relaxed) {
        match deck.deck.events().recv_timeout(Duration::from_millis(10)) {
            Ok(DeckEvent::Loaded { .. }) => deck.player.play(),
            Ok(DeckEvent::LoadFailed { reason, .. }) => panic!("the deck on air: {reason:?}"),
            _ => {}
        }
        if deck.player.ended() > ended {
            ended = deck.player.ended();
            deck.deck.load(songs.next().unwrap());
        }
    }
}

/// A click that loads a song of the library into the free deck, until it is ready to play, and then
/// how long its analysis takes.
fn load_a_song(app: &App, deck: &TestDeck, reader: &Connection, offset: u32, waits: &Waits) {
    let Some(item) = read_page(reader, &page_query("", offset))
        .unwrap()
        .items
        .pop()
    else {
        return;
    };
    let clicked = Instant::now();
    app.library
        .check_files(std::slice::from_ref(&item.song.id))
        .unwrap();
    let song = songs::get(reader, &item.song.id).unwrap().unwrap();
    if let Some(analysis_pass) = &app.analysis_pass {
        analysis_pass.analyze_next(&song.id);
    }
    deck.deck.load(&song.path);
    while !matches!(
        deck.deck.events().recv_timeout(WAIT).unwrap(),
        DeckEvent::Loaded { .. } | DeckEvent::LoadFailed { .. }
    ) {}
    waits.add("a click that loads a song", clicked.elapsed());
    while app.analysis_pass.is_some() && clicked.elapsed() < WAIT {
        if !songs::get(reader, &song.id)
            .unwrap()
            .unwrap()
            .needs_analysis()
        {
            waits.add("a click until that song is analysed", clicked.elapsed());
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

/// What a user does, over and over until `stop`. Each read is done twice: as the app does, and on a
/// read connection of its own.
fn work(app: &App, deck: &mut TestDeck, waits: &Waits, stop: &AtomicBool) {
    let reader = app.open_database();
    let mut random = rand::rng();
    let mut layout = app.layouts.active().unwrap();
    for round in 0_u32.. {
        let total = app.library.page(&page_query("", 0)).unwrap().total;
        let anywhere = random.random_range(0..total.max(1));
        let number = random.random_range(0..100_000).to_string();
        for (what, apart, query) in [
            (
                "opening the Library",
                "opening the Library (own connection)",
                page_query("", 0),
            ),
            (
                "scrolling to a page",
                "scrolling to a page (own connection)",
                page_query("", anywhere),
            ),
            (
                "a search that finds few",
                "a search that finds few (own connection)",
                page_query(&number, 0),
            ),
            (
                "a search for one letter",
                "a search for one letter (own connection)",
                page_query("e", 0),
            ),
        ] {
            waits.timed(what, || app.library.page(&query).unwrap());
            waits.timed(apart, || read_page(&reader, &query).unwrap());
            thread::sleep(SAMPLE_PAUSE);
            if stop.load(Ordering::Relaxed) {
                return;
            }
        }
        layout.instances[0].x = f64::from(round);
        let saved = layout.clone();
        waits.timed("saving a layout", || app.layouts.save(saved).unwrap());
        if round % 5 == 0 {
            load_a_song(app, deck, &reader, anywhere, waits);
        }
    }
}

/// Runs `until` while a deck plays, the window follows the library and the user works, and prints
/// how the engine and the user fared.
fn with_a_user(
    app: &App,
    sound: &mut Sound,
    what: &str,
    until: impl FnOnce(&Mutex<Progress>, Instant),
) {
    let Sound {
        engine,
        lateness,
        on_air,
        next,
        ..
    } = sound;
    let songs = files_in(&folder_from("ADDING_SONGS"));
    let (waits, progress) = (Waits::default(), Mutex::new(Progress::default()));
    let (stop, most) = (AtomicBool::new(false), Mutex::new(Resources::default()));
    let subscription = app.store.subscribe(QUEUE_CAPACITY);
    Resources::now(app.data.path()).print(&format!("{what}, at the start"));
    let engine_before = engine.stats();
    let underruns_before = on_air.player.underruns() + next.player.underruns();
    lateness.worst_nanos.store(0, Ordering::Relaxed);
    let processor_before = processor_time();
    let written_before = written_bytes();
    let started = Instant::now();
    thread::scope(|scope| {
        scope.spawn(|| play_on(on_air, &songs, &stop));
        scope.spawn(|| follow_as_the_window(app, &subscription, started, &progress, &waits, &stop));
        scope.spawn(|| work(app, next, &waits, &stop));
        scope.spawn(|| {
            while !stop.load(Ordering::Relaxed) {
                let now = Resources::now(app.data.path());
                let mut most = most.lock().unwrap();
                *most = most.most(now);
                drop(most);
                thread::sleep(SAMPLE_PAUSE);
            }
        });
        until(&progress, started);
        for (thread, time) in processor_time() {
            let before = processor_before.get(&thread).copied().unwrap_or_default();
            let time = time.saturating_sub(before);
            if time > started.elapsed() / 100 {
                println!("  {thread}: {:.1} s of processor time", time.as_secs_f64());
            }
        }
        stop.store(true, Ordering::Relaxed);
    });
    let took = started.elapsed();
    let engine = engine.stats();
    most.into_inner()
        .unwrap()
        .print(&format!("{what}, the most"));
    Resources::now(app.data.path()).print(&format!("{what}, at the end"));
    let late_blocks = engine.late_blocks - engine_before.late_blocks;
    let underruns = on_air.player.underruns() + next.player.underruns() - underruns_before;
    println!(
        "{what}: {late_blocks} late blocks of {}, {underruns} deck underruns, the render thread at \
         most {:.2} ms late, real-time priority {}",
        engine.blocks - engine_before.blocks,
        lateness.worst_nanos.load(Ordering::Relaxed) as f64 / 1e6,
        engine.realtime_priority
    );
    println!(
        "{what}: {} MB written to disk, for a database of {} MB",
        (written_bytes() - written_before) / 1_000_000,
        fs::metadata(database(&app.data)).unwrap().len() / 1_000_000
    );
    println!("{what}, {:.1} s of the user:", took.as_secs_f64());
    waits.print();
    assert_eq!((late_blocks, underruns), (0, 0));
}

/// Waits for the end of the add, and prints how it went.
fn wait_until_added(progress: &Mutex<Progress>) {
    while progress.lock().unwrap().finished.is_none() {
        thread::sleep(SAMPLE_PAUSE);
    }
    let progress = progress.lock().unwrap();
    println!(
        "  {} files in {:.1} s, of which counted in {:.1} s, {:.1} MB sent to the window",
        file_count(),
        progress.finished.unwrap().as_secs_f64(),
        progress.counted.unwrap().as_secs_f64(),
        progress.sent_bytes as f64 / 1e6
    );
    let steps: Vec<String> = progress
        .steps
        .iter()
        .map(|step| format!("{:.1}", step.as_secs_f64()))
        .collect();
    println!("  each 10,000 after {} s", steps.join(", "));
}

fn analysed(reader: &Connection) -> i64 {
    reader
        .query_row(
            "SELECT COUNT(*) FROM songs WHERE analyzed_at IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
#[ignore = "measures speed; run it by hand in a release build"]
fn a_deck_plays_on_while_files_are_added() {
    let mut app = App::start();
    let mut sound = app.start_sound();
    let reader = app.open_database();
    with_a_user(&app, &mut sound, "adding", |progress, _| {
        app.add_files(None);
        wait_until_added(progress);
        println!("  songs analysed meanwhile: {}", analysed(&reader));
    });
    with_a_user(&app, &mut sound, "analysing", |_, _| {
        thread::sleep(Duration::from_secs(30))
    });
    println!("  songs analysed by then: {}", analysed(&reader));
    app.analysis_pass = None;
    thread::sleep(Duration::from_secs(5));
    with_a_user(&app, &mut sound, "at rest", |_, _| {
        thread::sleep(Duration::from_secs(30))
    });
}

/// How long a stop and a quit take, in the count of the files and in the middle of the add.
#[test]
#[ignore = "measures speed; run it by hand in a release build"]
fn an_add_stops_and_quits_soon() {
    for after in [0.05, 0.3, 1.0, 3.0, 10.0].map(Duration::from_secs_f64) {
        let app = App::start();
        let import_id = app.add_files(None);
        thread::sleep(after);
        let waits = Waits::default();
        waits.timed("stopping", || app.library.stop_import(import_id).unwrap());
        waits.timed("quitting", || app.pool.shutdown());
        println!("stopped after {after:?}");
        waits.print();

        let app = App::start();
        app.add_files(None);
        thread::sleep(after);
        let waits = Waits::default();
        waits.timed("quitting: the jobs", || app.pool.shutdown());
        waits.timed("quitting: the database", || {
            app.writer
                .write(|_| Ok(()))
                .unwrap()
                .blocking_recv()
                .unwrap()
                .unwrap();
        });
        println!("quit after {after:?}");
        waits.print();
    }
}

/// 100,000 songs that are not on disk, in All media.
const SEED: &str = "
    WITH RECURSIVE numbers (number) AS (
        SELECT 0 UNION ALL SELECT number + 1 FROM numbers WHERE number < 99999
    )
    INSERT INTO songs (id, path, file_size, file_mtime, title, artist, album, duration_sec, added_at)
    SELECT 's' || number, '/music/' || number || '.mp3', 1, 1,
        'Song ' || (number * 7919 % 100000), 'Artist ' || (number % 1000),
        'Album ' || (number % 5000), number * 31 % 600, number
    FROM numbers;
    INSERT INTO folder_entries (folder_id, song_id, position)
    SELECT 'all-media', id, CAST(substr(id, 2) AS INTEGER) FROM songs;
";

/// Every batch moves the 100,000 items below it, so this is the slowest place to add at.
#[test]
#[ignore = "measures speed; run it by hand in a release build"]
fn files_are_added_at_the_top_of_a_large_library() {
    let app = App::start();
    let mut sound = app.start_sound();
    app.open_database().execute_batch(SEED).unwrap();
    with_a_user(&app, &mut sound, "adding at the top", |progress, _| {
        let first = &app.library.page(&page_query("", 0)).unwrap().items[0];
        app.add_files(Some(first.entry_id));
        wait_until_added(progress);
    });
}
