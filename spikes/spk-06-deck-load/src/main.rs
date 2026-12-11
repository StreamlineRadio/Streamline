use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use deck_load_bench::alloc::{CountingAllocator, peak_since_reset, reset_peak};
use deck_load_bench::deck::{self, codec_registry};
use deck_load_bench::media::{Storage, extension_of, file_id};
use deck_load_bench::play::{ENGINE_RATE, PlayConfig, PlayReport, RING_SECONDS, run_rounds};
use deck_load_bench::scan::{IoGate, ScanContext, ScanLoad, ScanPolicy, ScanStats, TAG_READERS};
use deck_load_bench::simdisk::{DiskProfile, SimDisk};
use deck_load_bench::stats::{Summary, exact_offset, summarize};
use deck_load_bench::{BenchResult, scan};
use rtrb::RingBuffer;
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::formats::SeekMode;

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

const USAGE: &str = "\
usage: deck-load-bench bench --dir <DIR> [options]
       deck-load-bench scan-cost --dir <DIR> [--profiles <LIST>] [--secs <S>] [--out <FILE>]

  --dir <DIR>          audio files to load (not recursive; the bench only reads them)
  --profiles <LIST>    disk,hdd,nas,wifi (default). disk = the disk DIR is on, cold cache.
                       hdd, nas and wifi simulate slower storage on top of DIR.
  --label <NAME>       what the disk is, for the report (default: disk)
  --reps <N>           cold loads per file and profile (default: 30)
  --ready-ms <MS>      audio decoded before a deck is ready (default: 100)
  --play-secs <S>      length of each real-time playback round (default: 12)
  --no-play            skip the real-time playback rounds
  --out <FILE>         also write the report to FILE

scan-cost measures how fast a library scan runs with no deck active, unthrottled and with the
scan yielding to decks, for 2 and 16 tag readers (--secs per run, default 10, 3 rounds).
";

const AUDIO_EXTENSIONS: [&str; 9] = [
    "mp3", "m4a", "mp4", "aac", "flac", "ogg", "oga", "opus", "wav",
];
const SEEK_POSITIONS: [f64; 9] = [0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9];
const SEEK_REPS: usize = 3;
const MP3_FRAME: i64 = 1152;

#[derive(PartialEq)]
enum Command {
    Bench,
    ScanCost,
}

struct Options {
    command: Command,
    dir: PathBuf,
    profiles: Vec<String>,
    label: String,
    reps: usize,
    ready_ms: f64,
    play_secs: f64,
    play: bool,
    scan_secs: f64,
    out: Option<PathBuf>,
}

fn parse_options() -> Result<Options, String> {
    let mut arguments = std::env::args().skip(1);
    let command = match arguments.next().as_deref() {
        Some("bench") => Command::Bench,
        Some("scan-cost") => Command::ScanCost,
        _ => return Err(USAGE.to_owned()),
    };
    let mut options = Options {
        command,
        dir: PathBuf::new(),
        profiles: ["disk", "hdd", "nas", "wifi"].map(str::to_owned).to_vec(),
        label: "disk".to_owned(),
        reps: 30,
        ready_ms: 100.0,
        play_secs: 12.0,
        play: true,
        scan_secs: 10.0,
        out: None,
    };
    while let Some(flag) = arguments.next() {
        let mut value = || {
            arguments
                .next()
                .ok_or(format!("{flag} needs a value\n\n{USAGE}"))
        };
        match flag.as_str() {
            "--dir" => options.dir = PathBuf::from(value()?),
            "--profiles" => {
                options.profiles = value()?.split(',').map(str::to_owned).collect();
            }
            "--label" => options.label = value()?,
            "--reps" => options.reps = value()?.parse().map_err(|_| "--reps: not a number")?,
            "--ready-ms" => {
                options.ready_ms = value()?.parse().map_err(|_| "--ready-ms: not a number")?;
            }
            "--play-secs" => {
                options.play_secs = value()?.parse().map_err(|_| "--play-secs: not a number")?;
            }
            "--no-play" => options.play = false,
            "--secs" => options.scan_secs = value()?.parse().map_err(|_| "--secs: not a number")?,
            "--out" => options.out = Some(PathBuf::from(value()?)),
            _ => return Err(format!("unknown option {flag}\n\n{USAGE}")),
        }
    }
    if options.dir.as_os_str().is_empty() {
        return Err(USAGE.to_owned());
    }
    for profile in &options.profiles {
        if profile != "disk" && DiskProfile::by_name(profile).is_none() {
            return Err(format!("unknown profile {profile}"));
        }
    }
    Ok(options)
}

fn main() {
    let options = match parse_options() {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    let outcome = match options.command {
        Command::Bench => run(&options),
        Command::ScanCost => run_scan_cost(&options),
    };
    if let Err(err) = outcome {
        eprintln!("deck-load-bench: {err}");
        std::process::exit(1);
    }
}

fn audio_files(dir: &Path) -> BenchResult<Vec<PathBuf>> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.is_file()
                && extension_of(path).is_some_and(|extension| {
                    AUDIO_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str())
                })
        })
        .collect();
    files.sort();
    if files.is_empty() {
        return Err(format!("no audio files in {}", dir.display()).into());
    }
    Ok(files)
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

fn megabytes(bytes: f64) -> f64 {
    bytes / (1024.0 * 1024.0)
}

fn ms_since(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

fn run(options: &Options) -> BenchResult<()> {
    let files = audio_files(&options.dir)?;
    let codecs = Arc::new(codec_registry());
    let mut report = String::new();
    let mut failures = Vec::new();

    writeln!(report, "# SPK-06 deck-load bench: {}\n", options.label)?;
    writeln!(
        report,
        "{} files in `{}`. Ready after {} ms of audio. {} cold loads per file and profile. \
         {} CPU threads, {} analysis threads in the scan load.\n",
        files.len(),
        options.dir.display(),
        options.ready_ms,
        options.reps,
        std::thread::available_parallelism().map_or(1, |count| count.get()),
        scan::analysis_threads(),
    )?;
    writeln!(report, "Load average at the start: {}.\n", load_average())?;
    if !cfg!(target_os = "linux") {
        writeln!(
            report,
            "Not Linux: the disk profile can't evict files, so its loads may be warm.\n"
        )?;
    }

    eprintln!("memory and full preload");
    memory_section(
        &mut report,
        &files,
        &codecs,
        options.ready_ms,
        &mut failures,
    )?;
    save_partial(options, &report)?;

    for profile_name in &options.profiles {
        let storage = Arc::new(match DiskProfile::by_name(profile_name) {
            Some(profile) => {
                warm_page_cache(&files)?;
                Storage::Sim(Arc::new(SimDisk::new(profile)))
            }
            None => Storage::Disk,
        });
        eprintln!("profile {profile_name}");
        profile_section(
            &mut report,
            options,
            &files,
            &storage,
            &codecs,
            &mut failures,
        )?;
        save_partial(options, &report)?;
    }

    writeln!(report, "Load average at the end: {}.\n", load_average())?;
    if !failures.is_empty() {
        writeln!(report, "## Failures\n")?;
        for failure in &failures {
            writeln!(report, "- {failure}")?;
        }
    }

    print!("{report}");
    if let Some(out) = &options.out {
        fs::write(out, &report)?;
    }
    Ok(())
}

const SCAN_POLICIES: [ScanPolicy; 3] = [
    ScanPolicy::Unthrottled,
    ScanPolicy::Yield,
    ScanPolicy::OneAtATime,
];
const SCAN_COST_READERS: [usize; 2] = [2, 16];
const SCAN_COST_ROUNDS: usize = 3;

/// What the yield rule costs the scan when no deck is active: the same scan, with and without it.
fn run_scan_cost(options: &Options) -> BenchResult<()> {
    let files = audio_files(&options.dir)?;
    let codecs = Arc::new(codec_registry());
    let mut report = String::new();
    writeln!(report, "# SPK-06 scan cost of the yield rule\n")?;
    writeln!(
        report,
        "{} files in `{}`. No deck loads or seeks during these runs. {} s per run, {} rounds, \
         runs alternate between the policies. {} CPU threads, {} analysis threads. Load average \
         at the start: {}.\n",
        files.len(),
        options.dir.display(),
        options.scan_secs,
        SCAN_COST_ROUNDS,
        std::thread::available_parallelism().map_or(1, |count| count.get()),
        scan::analysis_threads(),
        load_average(),
    )?;
    for profile_name in &options.profiles {
        let storage = Arc::new(match DiskProfile::by_name(profile_name) {
            Some(profile) => {
                warm_page_cache(&files)?;
                Storage::Sim(Arc::new(SimDisk::new(profile)))
            }
            None => Storage::Disk,
        });
        eprintln!("profile {profile_name}");
        let gate = Arc::new(IoGate::default());
        let label = match storage.as_ref() {
            Storage::Disk => options.label.as_str(),
            Storage::Sim(disk) => disk.profile.name,
        };
        writeln!(report, "## Profile: {label}\n")?;
        writeln!(
            report,
            "Per second, median (lowest to highest) over the rounds.\n"
        )?;
        writeln!(
            report,
            "| tag readers | scan | tag reads/s | full decodes/s |"
        )?;
        writeln!(report, "|---:|---|---:|---:|")?;
        for tag_readers in SCAN_COST_READERS {
            let mut rates: [(Vec<f64>, Vec<f64>); SCAN_POLICIES.len()] = Default::default();
            for _ in 0..SCAN_COST_ROUNDS {
                for (policy_index, policy) in SCAN_POLICIES.into_iter().enumerate() {
                    let scan = ScanLoad::start(
                        files.clone(),
                        ScanContext {
                            storage: Arc::clone(&storage),
                            codecs: Arc::clone(&codecs),
                            gate: Arc::clone(&gate),
                            policy,
                            tag_readers,
                        },
                    );
                    let started = Instant::now();
                    std::thread::sleep(std::time::Duration::from_secs_f64(options.scan_secs));
                    let seconds = started.elapsed().as_secs_f64();
                    let stats = scan.stop();
                    rates[policy_index]
                        .0
                        .push(stats.files_tagged as f64 / seconds);
                    rates[policy_index]
                        .1
                        .push(stats.files_analyzed as f64 / seconds);
                }
            }
            for (policy, (tagged, analyzed)) in
                ["unthrottled", "yielding", "yielding, one at a time"]
                    .iter()
                    .zip(&rates)
            {
                writeln!(
                    report,
                    "| {tag_readers} | {policy} | {} | {} |",
                    spread(tagged),
                    spread(analyzed)
                )?;
            }
        }
        writeln!(report)?;
    }
    print!("{report}");
    if let Some(out) = &options.out {
        fs::write(out, &report)?;
    }
    Ok(())
}

fn spread(values: &[f64]) -> String {
    let summary = summarize(values).expect("at least one round");
    let lowest = values.iter().copied().fold(f64::INFINITY, f64::min);
    format!("{:.1} ({lowest:.1} to {:.1})", summary.p50, summary.max)
}

/// Writes the report so far, so a crash late in a long run keeps the finished sections.
fn save_partial(options: &Options, report: &str) -> BenchResult<()> {
    if let Some(out) = &options.out {
        fs::write(out, report)?;
    }
    Ok(())
}

/// Other work on the machine shows up in the numbers, so the report records how busy it was.
fn load_average() -> String {
    fs::read_to_string("/proc/loadavg").map_or_else(
        |_| "unknown".to_owned(),
        |text| {
            text.split_whitespace()
                .take(3)
                .collect::<Vec<_>>()
                .join(" ")
        },
    )
}

fn warm_page_cache(files: &[PathBuf]) -> BenchResult<()> {
    for path in files {
        fs::read(path)?;
    }
    Ok(())
}

fn memory_section(
    report: &mut String,
    files: &[PathBuf],
    codecs: &CodecRegistry,
    ready_ms: f64,
    failures: &mut Vec<String>,
) -> BenchResult<()> {
    writeln!(report, "## Memory per deck and full preload\n")?;
    writeln!(
        report,
        "Streaming: heap peak for load, a full {RING_SECONDS} s ring, a seek and a refill. \
         Preload: the whole song decoded to f32, cold from this disk.\n"
    )?;
    writeln!(
        report,
        "| file | file MB | length s | streaming peak MB | preload PCM MB | preload time ms |"
    )?;
    writeln!(report, "|---|---:|---:|---:|---:|---:|")?;
    for path in files {
        let name = name_of(path);
        let file_bytes = fs::metadata(path)?.len() as f64;
        let streaming = streaming_peak(path, codecs, ready_ms);
        let preload = full_preload(path, codecs);
        match (streaming, preload) {
            (Ok(streaming_bytes), Ok((pcm_bytes, seconds, preload_ms))) => writeln!(
                report,
                "| {name} | {:.1} | {seconds:.0} | {:.2} | {:.1} | {preload_ms:.0} |",
                megabytes(file_bytes),
                megabytes(streaming_bytes as f64),
                megabytes(pcm_bytes),
            )?,
            (Err(err), _) | (_, Err(err)) => failures.push(format!("memory {name}: {err}")),
        }
    }
    writeln!(report)?;
    Ok(())
}

fn streaming_peak(path: &Path, codecs: &CodecRegistry, ready_ms: f64) -> BenchResult<usize> {
    reset_peak();
    let media = Storage::Disk.open(path, 0)?;
    let mut loaded = deck::load(media, extension_of(path), codecs, ready_ms)?;
    let (mut producer, mut consumer) =
        RingBuffer::<f32>::new(RING_SECONDS * ENGINE_RATE as usize * loaded.source.channels);
    let ring_samples = RING_SECONDS * loaded.source.sample_rate as usize * loaded.source.channels;
    let mut buffer = Vec::new();
    let mut fill = |producer: &mut rtrb::Producer<f32>,
                    source: &mut deck::DeckSource,
                    first: &[f32]|
     -> BenchResult<()> {
        let _ = producer.push_partial_slice(first);
        while producer.buffer().capacity() - producer.slots() < ring_samples {
            buffer.clear();
            source.decode_frames(4096, &mut buffer)?;
            if buffer.is_empty() {
                break;
            }
            let _ = producer.push_partial_slice(&buffer);
        }
        Ok(())
    };
    fill(&mut producer, &mut loaded.source, &loaded.ready)?;
    if let Some(duration) = loaded.source.duration_secs {
        loaded.source.seek_until_ready(
            duration * 0.5,
            SeekMode::Accurate,
            ready_ms,
            &mut loaded.ready,
        )?;
        let queued = consumer.slots();
        consumer.read_chunk(queued)?.commit_all();
        fill(&mut producer, &mut loaded.source, &loaded.ready)?;
    }
    Ok(peak_since_reset())
}

fn full_preload(path: &Path, codecs: &CodecRegistry) -> BenchResult<(f64, f64, f64)> {
    Storage::Disk.make_cold(path, 0)?;
    let started = Instant::now();
    let preloaded = deck::preload(Storage::Disk.open(path, 0)?, extension_of(path), codecs)?;
    let preload_ms = ms_since(started);
    let pcm_bytes = (preloaded.samples.len() * size_of::<f32>()) as f64;
    let seconds = preloaded.samples.len() as f64
        / preloaded.channels as f64
        / f64::from(preloaded.sample_rate);
    Ok((pcm_bytes, seconds, preload_ms))
}

#[derive(Default)]
struct FileResults {
    ttfa_cold: Vec<f64>,
    probe_cold: Vec<f64>,
    ttfa_warm: Vec<f64>,
    seek_coarse: Vec<f64>,
    seek_accurate: Vec<f64>,
    coarse_error_secs: Vec<f64>,
    coarse_bad_frames: usize,
    coarse_unmatched: usize,
    ttfa_scan: [Vec<f64>; SCAN_POLICIES.len()],
    seek_scan: [Vec<f64>; SCAN_POLICIES.len()],
}

fn profile_section(
    report: &mut String,
    options: &Options,
    files: &[PathBuf],
    storage: &Arc<Storage>,
    codecs: &Arc<CodecRegistry>,
    failures: &mut Vec<String>,
) -> BenchResult<()> {
    let label = match storage.as_ref() {
        Storage::Disk => options.label.as_str(),
        Storage::Sim(disk) => disk.profile.name,
    };
    let target_ms = if matches!(storage.as_ref(), Storage::Disk) {
        50.0
    } else {
        150.0
    };
    let mut results: Vec<FileResults> = files.iter().map(|_| FileResults::default()).collect();
    let gate = Arc::new(IoGate::default());
    let mut note = |failure: String| failures.push(format!("{label}: {failure}"));

    eprintln!("  cold and warm loads");
    for path in files {
        // One untimed load per file first: the first probe in a process pays one-time setup.
        let _ = timed_load(storage, codecs, path, options.ready_ms, false, None);
    }
    for _ in 0..options.reps {
        for (path, file_results) in files.iter().zip(&mut results) {
            match timed_load(storage, codecs, path, options.ready_ms, true, None) {
                Ok((ttfa_ms, probe_ms)) => {
                    file_results.ttfa_cold.push(ttfa_ms);
                    file_results.probe_cold.push(probe_ms);
                }
                Err(err) => note(format!("cold load {}: {err}", name_of(path))),
            }
            match timed_load(storage, codecs, path, options.ready_ms, false, None) {
                Ok((ttfa_ms, _)) => file_results.ttfa_warm.push(ttfa_ms),
                Err(err) => note(format!("warm load {}: {err}", name_of(path))),
            }
        }
    }

    eprintln!("  cold seeks");
    for (path, file_results) in files.iter().zip(&mut results) {
        let reference = if matches!(storage.as_ref(), Storage::Disk) && is_mp3(path) {
            deck::preload(Storage::Disk.open(path, 0)?, extension_of(path), codecs).ok()
        } else {
            None
        };
        for mode in [SeekMode::Coarse, SeekMode::Accurate] {
            for &fraction in SEEK_POSITIONS
                .iter()
                .cycle()
                .take(SEEK_POSITIONS.len() * SEEK_REPS)
            {
                match timed_seek(
                    storage,
                    codecs,
                    path,
                    fraction,
                    mode,
                    options.ready_ms,
                    None,
                ) {
                    Ok(mut seek) => {
                        if mode == SeekMode::Coarse {
                            file_results.seek_coarse.push(seek.ms);
                            if let Some(reference) = &reference {
                                match coarse_check(reference, &mut seek)? {
                                    Some(check) => {
                                        file_results.coarse_error_secs.push(check.error_secs);
                                        file_results.coarse_bad_frames =
                                            file_results.coarse_bad_frames.max(check.bad_frames);
                                    }
                                    None => file_results.coarse_unmatched += 1,
                                }
                            }
                        } else {
                            file_results.seek_accurate.push(seek.ms);
                        }
                    }
                    Err(err) => note(format!("seek {} {mode:?}: {err}", name_of(path))),
                }
            }
        }
    }

    let mut scan_stats = [ScanStats::default(); SCAN_POLICIES.len()];
    for (policy_index, policy) in SCAN_POLICIES.into_iter().enumerate() {
        eprintln!("  loads and seeks during a scan ({policy:?})");
        let scan = ScanLoad::start(
            files.to_vec(),
            ScanContext {
                storage: Arc::clone(storage),
                codecs: Arc::clone(codecs),
                gate: Arc::clone(&gate),
                policy,
                tag_readers: TAG_READERS,
            },
        );
        for _ in 0..options.reps.div_ceil(2) {
            for (path, file_results) in files.iter().zip(&mut results) {
                match timed_load(storage, codecs, path, options.ready_ms, true, Some(&gate)) {
                    Ok((ttfa_ms, _)) => file_results.ttfa_scan[policy_index].push(ttfa_ms),
                    Err(err) => note(format!("scan load {}: {err}", name_of(path))),
                }
            }
        }
        for (path, file_results) in files.iter().zip(&mut results) {
            for fraction in [0.25, 0.5, 0.75, 0.25, 0.5, 0.75] {
                match timed_seek(
                    storage,
                    codecs,
                    path,
                    fraction,
                    SeekMode::Accurate,
                    options.ready_ms,
                    Some(&gate),
                ) {
                    Ok(seek) => file_results.seek_scan[policy_index].push(seek.ms),
                    Err(err) => note(format!("scan seek {}: {err}", name_of(path))),
                }
            }
        }
        scan_stats[policy_index] = scan.stop();
    }

    let mut play_reports = Vec::new();
    if options.play {
        for policy in SCAN_POLICIES {
            eprintln!("  real-time playback during a scan ({policy:?})");
            let scan = ScanLoad::start(
                files.to_vec(),
                ScanContext {
                    storage: Arc::clone(storage),
                    codecs: Arc::clone(codecs),
                    gate: Arc::clone(&gate),
                    policy,
                    tag_readers: TAG_READERS,
                },
            );
            let config = PlayConfig {
                files: files.to_vec(),
                decks: 3,
                round_secs: options.play_secs,
                seeks: vec![
                    (options.play_secs / 3.0, 0.5),
                    (options.play_secs * 2.0 / 3.0, 0.85),
                ],
                ready_ms: options.ready_ms,
            };
            let play_report = run_rounds(&config, storage, codecs, Some(&gate));
            for failure in &play_report.failures {
                note(format!("playback: {failure}"));
            }
            play_reports.push((policy, play_report, scan.stop()));
        }
    }

    write_profile(
        report,
        label,
        target_ms,
        files,
        &results,
        &scan_stats,
        &play_reports,
    )
}

fn timed_load(
    storage: &Storage,
    codecs: &CodecRegistry,
    path: &Path,
    ready_ms: f64,
    cold: bool,
    gate: Option<&IoGate>,
) -> BenchResult<(f64, f64)> {
    let id = file_id(path);
    if cold {
        storage.make_cold(path, id)?;
    }
    let _foreground = gate.map(IoGate::foreground);
    let started = Instant::now();
    let loaded = deck::load(
        storage.open(path, id)?,
        extension_of(path),
        codecs,
        ready_ms,
    )?;
    let ttfa_ms = ms_since(started);
    Ok((ttfa_ms, loaded.timings.probe_ms))
}

struct TimedSeek {
    ms: f64,
    position_secs: f64,
    loaded: deck::Loaded,
}

fn timed_seek(
    storage: &Storage,
    codecs: &CodecRegistry,
    path: &Path,
    fraction: f64,
    mode: SeekMode,
    ready_ms: f64,
    gate: Option<&IoGate>,
) -> BenchResult<TimedSeek> {
    let id = file_id(path);
    let mut loaded = deck::load(
        storage.open(path, id)?,
        extension_of(path),
        codecs,
        ready_ms,
    )?;
    let duration = loaded.source.duration_secs.ok_or("unknown duration")?;
    storage.make_cold(path, id)?;
    let _foreground = gate.map(IoGate::foreground);
    let seeked =
        loaded
            .source
            .seek_until_ready(duration * fraction, mode, ready_ms, &mut loaded.ready)?;
    Ok(TimedSeek {
        ms: seeked.ms,
        position_secs: seeked.position_secs,
        loaded,
    })
}

struct CoarseCheck {
    error_secs: f64,
    bad_frames: usize,
}

/// Compares the audio after a coarse MP3 seek with a full decode. Returns how far the real
/// position is from the reported one, and how many MP3 frames at the start decode wrong.
fn coarse_check(
    reference: &deck::Preloaded,
    seek: &mut TimedSeek,
) -> BenchResult<Option<CoarseCheck>> {
    const SETTLE_FRAMES: usize = 8;
    const WINDOW_FRAMES: usize = 2048;
    let frame = MP3_FRAME as usize;
    let channels = seek.loaded.source.channels;
    let sample_rate = seek.loaded.source.sample_rate;
    let skip = SETTLE_FRAMES * frame;
    let wanted = (skip + WINDOW_FRAMES).saturating_sub(seek.loaded.ready_frames());
    seek.loaded
        .source
        .decode_frames(wanted, &mut seek.loaded.ready)?;
    let Some(window) = seek
        .loaded
        .ready
        .get(skip * channels..(skip + WINDOW_FRAMES) * channels)
    else {
        return Ok(None);
    };
    let claimed = (seek.position_secs * f64::from(sample_rate)).round() as i64;
    let Some(found) = exact_offset(
        &reference.samples,
        window,
        channels,
        claimed + skip as i64,
        MP3_FRAME,
    ) else {
        return Ok(None);
    };
    let real_start = (found - skip as i64) as usize;
    let bad_frames = (0..SETTLE_FRAMES)
        .take_while(|&index| {
            let decoded =
                &seek.loaded.ready[index * frame * channels..(index + 1) * frame * channels];
            let expected_start = (real_start + index * frame) * channels;
            let expected = &reference.samples[expected_start..expected_start + decoded.len()];
            decoded != expected
        })
        .count();
    Ok(Some(CoarseCheck {
        error_secs: (real_start as i64 - claimed) as f64 / f64::from(sample_rate),
        bad_frames,
    }))
}

fn cell(values: &[f64]) -> String {
    summarize(values).map_or_else(|| "–".to_owned(), |summary| format!("{:.1}", summary.p95))
}

fn cells(per_policy: &[Vec<f64>]) -> String {
    let cells: Vec<String> = per_policy.iter().map(|values| cell(values)).collect();
    cells.join(" / ")
}

fn is_mp3(path: &Path) -> bool {
    extension_of(path).is_some_and(|extension| extension.eq_ignore_ascii_case("mp3"))
}

fn cell_full(values: &[f64]) -> String {
    summarize(values).map_or_else(
        || "–".to_owned(),
        |Summary { p50, p95, max, .. }| format!("{p50:.1} / {p95:.1} / {max:.1}"),
    )
}

fn worst_p95(values: impl Iterator<Item = Vec<f64>>) -> f64 {
    values
        .filter_map(|values| summarize(&values).map(|summary| summary.p95))
        .fold(0.0, f64::max)
}

fn write_profile(
    report: &mut String,
    label: &str,
    target_ms: f64,
    files: &[PathBuf],
    results: &[FileResults],
    scan_stats: &[ScanStats; SCAN_POLICIES.len()],
    play_reports: &[(ScanPolicy, PlayReport, ScanStats)],
) -> BenchResult<()> {
    writeln!(report, "## Profile: {label}\n")?;
    writeln!(
        report,
        "Times in ms. TTFA = time to first audio (load until ready). p50 / p95 / max for cold \
         loads, p95 elsewhere. Seeks are cold. Scan columns: unthrottled / yielding / yielding \
         one at a time. Seeks in a scan are accurate.\n"
    )?;
    writeln!(
        report,
        "| file | TTFA cold | probe p50 | TTFA warm | seek coarse | seek accurate | \
         TTFA in scan | seek in scan |"
    )?;
    writeln!(report, "|---|---:|---:|---:|---:|---:|---:|---:|")?;
    for (path, file_results) in files.iter().zip(results) {
        let probe = summarize(&file_results.probe_cold)
            .map_or_else(|| "–".to_owned(), |summary| format!("{:.1}", summary.p50));
        writeln!(
            report,
            "| {} | {} | {probe} | {} | {} | {} | {} | {} |",
            name_of(path),
            cell_full(&file_results.ttfa_cold),
            cell(&file_results.ttfa_warm),
            cell(&file_results.seek_coarse),
            cell(&file_results.seek_accurate),
            cells(&file_results.ttfa_scan),
            cells(&file_results.seek_scan),
        )?;
    }
    writeln!(report)?;

    let errors: Vec<String> = files
        .iter()
        .zip(results)
        .filter(|(_, file_results)| {
            !file_results.coarse_error_secs.is_empty() || file_results.coarse_unmatched > 0
        })
        .map(|(path, file_results)| {
            let worst = file_results
                .coarse_error_secs
                .iter()
                .fold(0.0_f64, |worst, error| worst.max(error.abs()));
            let unmatched = match file_results.coarse_unmatched {
                0 => String::new(),
                count => format!(" ({count} seeks not located)"),
            };
            format!(
                "{} {worst:.2} s, up to {} bad frames{unmatched}",
                name_of(path),
                file_results.coarse_bad_frames
            )
        })
        .collect();
    if !errors.is_empty() {
        writeln!(
            report,
            "Coarse MP3 seeks, worst distance between the reported and the real position, and \
             how many MP3 frames right after the seek decode wrong: {}.\n",
            errors.join(", ")
        )?;
    }

    writeln!(
        report,
        "Scan throughput while measuring, tag reads and full decodes: unthrottled {} and {}, \
         yielding {} and {}, yielding one at a time {} and {}.\n",
        scan_stats[0].files_tagged,
        scan_stats[0].files_analyzed,
        scan_stats[1].files_tagged,
        scan_stats[1].files_analyzed,
        scan_stats[2].files_tagged,
        scan_stats[2].files_analyzed
    )?;

    if !play_reports.is_empty() {
        writeln!(
            report,
            "Real-time playback, 3 decks, loads and seeks during a scan. Cut off: loads or seeks \
             still running when the round ended.\n"
        )?;
        writeln!(
            report,
            "| scan | xruns | late engine blocks | blocks | load p95 ms | seek p95 ms | \
             cut off | scan files |"
        )?;
        writeln!(report, "|---|---:|---:|---:|---:|---:|---:|---:|")?;
        for (policy, play, stats) in play_reports {
            writeln!(
                report,
                "| {policy:?} | {} | {} | {} | {} | {} | {} | {} |",
                play.xruns,
                play.late_blocks,
                play.blocks,
                cell(&play.loads_ms),
                cell(&play.seeks_ms),
                play.unfinished,
                stats.files_tagged + stats.files_analyzed,
            )?;
        }
        writeln!(report)?;
    }

    let cold = worst_p95(
        results
            .iter()
            .map(|file_results| file_results.ttfa_cold.clone()),
    );
    let seek_cue = worst_p95(
        results
            .iter()
            .map(|file_results| file_results.seek_accurate.clone()),
    );
    let seek_scrub = worst_p95(
        files
            .iter()
            .zip(results)
            .filter(|(path, _)| is_mp3(path))
            .map(|(_, file_results)| file_results.seek_coarse.clone()),
    );
    let scan_serial = worst_p95(
        results
            .iter()
            .map(|file_results| file_results.ttfa_scan[2].clone()),
    );
    let scan_yield = worst_p95(
        results
            .iter()
            .map(|file_results| file_results.ttfa_scan[1].clone()),
    );
    let scan_unthrottled = worst_p95(
        results
            .iter()
            .map(|file_results| file_results.ttfa_scan[0].clone()),
    );
    let xruns: u64 = play_reports.iter().map(|(_, play, _)| play.xruns).sum();
    let verdict = |passed: bool| if passed { "pass" } else { "FAIL" };
    writeln!(
        report,
        "Against the targets: worst cold TTFA p95 {cold:.1} ms (target {target_ms} ms, {}); \
         worst accurate seek p95 (cue points) {seek_cue:.1} ms (target 100 ms, {}); \
         worst coarse MP3 seek p95 (scrubbing) {seek_scrub:.1} ms ({}); \
         worst TTFA p95 during a scan {scan_unthrottled:.1} ms unthrottled ({}), \
         {scan_yield:.1} ms yielding ({}), {scan_serial:.1} ms yielding one at a time ({}); \
         xruns {xruns} ({}).\n",
        verdict(cold <= target_ms),
        verdict(seek_cue <= 100.0),
        verdict(seek_scrub <= 100.0),
        verdict(scan_unthrottled <= target_ms),
        verdict(scan_yield <= target_ms),
        verdict(scan_serial <= target_ms),
        verdict(xruns == 0),
    )?;
    Ok(())
}
