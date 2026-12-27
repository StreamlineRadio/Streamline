//! The thread that writes a recording: on a real folder, and on disks that fail, hang or are slow.

use std::f32::consts::TAU;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use streamline_encode::{
    BitrateMode, Codec, CodecError, Encoder, EncoderStatus, FlacCodec, MakeCodec, Mp3Codec,
    OpusCodec, PcmFormat, PcmWriter, Rotation, StreamTags, VorbisCodec,
};
use streamline_media::{Deck, DeckEvent};
use streamline_stream::{Disk, FileError, FileOutput, FileStatus, OutputFile};
use tempfile::TempDir;

const WAIT: Duration = Duration::from_secs(20);
const FORMAT: PcmFormat = PcmFormat {
    sample_rate: 48_000,
    channels: 2,
};
/// 24-bit samples are this many steps from 0 to full scale.
const STEPS: f32 = 8_388_608.0;
/// Of a FLAC frame, and more than an encoder thread takes at once.
const BLOCK_FRAMES: usize = 4_096;

/// A tone that gets higher all the time, in the steps that FLAC keeps, so it comes back as it is.
fn sweep(frames: usize) -> Vec<f32> {
    (0..frames)
        .flat_map(|frame| {
            let seconds = frame as f32 / 48_000.0;
            [300.0, 500.0].map(|from| {
                let sample = 0.4 * (TAU * seconds * (from + 400.0 * seconds)).sin();
                (sample * STEPS).round() / STEPS
            })
        })
        .collect()
}

fn maker<C: Codec + 'static>(
    make: impl Fn() -> Result<C, CodecError> + Send + 'static,
) -> MakeCodec {
    Box::new(move || Ok(Box::new(make()?)))
}

fn flac() -> MakeCodec {
    maker(|| FlacCodec::new(FORMAT))
}

fn every(milliseconds: u64) -> Rotation {
    Rotation {
        every: Some(Duration::from_millis(milliseconds)),
        max_bytes: None,
    }
}

/// An encoder and the thread that writes its files.
struct Recording {
    encoder: Encoder,
    pcm: PcmWriter,
    output: FileOutput,
    files: mpsc::Receiver<FileStatus>,
    encoder_statuses: mpsc::Receiver<EncoderStatus>,
}

impl Recording {
    fn start(template: &Path, extension: &'static str, make_codec: MakeCodec) -> Self {
        Self::rotate(template, extension, make_codec, Rotation::default())
    }

    fn rotate(
        template: &Path,
        extension: &'static str,
        make_codec: MakeCodec,
        rotation: Rotation,
    ) -> Self {
        Self::begin(make_codec, rotation, |reader, on_status| {
            FileOutput::start(text(template), extension, reader, on_status)
        })
    }

    fn on(disk: impl Disk, template: &Path, make_codec: MakeCodec) -> Self {
        Self::begin(make_codec, Rotation::default(), |reader, on_status| {
            FileOutput::start_on(disk, text(template), "flac", reader, on_status)
        })
    }

    fn begin(
        make_codec: MakeCodec,
        rotation: Rotation,
        start: impl FnOnce(
            streamline_encode::ByteReader,
            Box<dyn FnMut(FileStatus) + Send>,
        ) -> io::Result<FileOutput>,
    ) -> Self {
        let (encoder_sender, encoder_statuses) = mpsc::channel();
        let (encoder, pcm, reader) = Encoder::start_files(make_codec, rotation, move |status| {
            let _ = encoder_sender.send(status);
        })
        .unwrap();
        let (sender, files) = mpsc::channel();
        let output = start(
            reader,
            Box::new(move |status| {
                let _ = sender.send(status);
            }),
        )
        .unwrap();
        Self {
            encoder,
            pcm,
            output,
            files,
            encoder_statuses,
        }
    }

    /// Ends the encoder, as a stop does, and gives what the thread said and the last status of the
    /// encoder. The thread is done by then.
    fn stop(self) -> (Vec<FileStatus>, EncoderStatus) {
        drop(self.encoder);
        self.output.finish();
        assert!(self.output.wait_until(Instant::now() + WAIT));
        (
            self.files.try_iter().collect(),
            self.encoder_statuses.try_iter().last().unwrap(),
        )
    }
}

fn text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

/// Records all of `pcm`, up to the 2 seconds that the ring to the encoder holds.
fn record(
    template: &Path,
    extension: &'static str,
    make_codec: MakeCodec,
    rotation: Rotation,
    pcm: &[f32],
) -> Vec<PathBuf> {
    let mut recording = Recording::rotate(template, extension, make_codec, rotation);
    recording.pcm.push(pcm);
    let (statuses, _) = recording.stop();
    statuses
        .into_iter()
        .map(|status| match status {
            FileStatus::Writing(path) => path,
            failed => panic!("{failed:?}"),
        })
        .collect()
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// Everything a deck plays of the file.
fn play(path: &Path) -> Vec<f32> {
    let (deck, mut output) = Deck::new(Arc::default()).unwrap();
    let deadline = Instant::now() + WAIT;
    deck.load(path);
    loop {
        output.sync();
        match deck.events().recv_timeout(Duration::from_millis(1)) {
            Ok(DeckEvent::Loaded { .. }) => break,
            Ok(event) => panic!("{event:?}"),
            Err(_) => assert!(Instant::now() < deadline, "the deck never loaded"),
        }
    }
    let mut played = Vec::new();
    let mut block = [0.0; 960];
    while !output.is_finished() {
        assert!(Instant::now() < deadline, "{} samples in", played.len());
        let frames = output.read(&mut block);
        played.extend_from_slice(&block[..2 * frames]);
        if frames == 0 {
            thread::sleep(Duration::from_millis(1));
        }
    }
    played
}

/// Whether the header of the FLAC file has its length, which only the end of a recording knows.
fn has_length(path: &Path) -> bool {
    let header = fs::read(path).unwrap();
    header[22..26] != [0; 4]
}

#[test]
fn every_format_is_recorded_in_files_that_are_complete() {
    let pcm = sweep(60_000);
    let formats: [(&str, MakeCodec); 4] = [
        (
            "mp3",
            maker(|| Mp3Codec::for_file(128, BitrateMode::Constant, FORMAT)),
        ),
        (
            "ogg",
            maker(|| VorbisCodec::new(128, FORMAT, StreamTags::default())),
        ),
        (
            "opus",
            maker(|| OpusCodec::new(128, FORMAT, StreamTags::default())),
        ),
        ("flac", flac()),
    ];
    for (extension, make_codec) in formats {
        let folder = tempfile::tempdir().unwrap();
        let template = folder.path().join("show.{format}");

        let paths = record(&template, extension, make_codec, every(500), &pcm);

        assert_eq!(
            paths,
            ["show", "show (2)", "show (3)"]
                .map(|name| folder.path().join(format!("{name}.{extension}")))
        );
        let lengths: Vec<usize> = paths.iter().map(|path| play(path).len() / 2).collect();
        assert_eq!(lengths, [24_000, 24_000, 12_000], "{extension}");
    }
}

#[test]
fn the_files_together_are_the_audio_that_went_in() {
    let folder = tempfile::tempdir().unwrap();
    let pcm = sweep(70_001);

    let paths = record(
        &folder.path().join("show"),
        "flac",
        flac(),
        every(333),
        &pcm,
    );

    assert_eq!(paths.len(), 5);
    assert!(paths.iter().all(|path| has_length(path)));
    let played: Vec<f32> = paths.iter().flat_map(|path| play(path)).collect();
    assert!(played == pcm);
}

#[test]
fn a_file_that_exists_is_never_overwritten() {
    let folder = tempfile::tempdir().unwrap();
    for name in ["show.flac", "show (2).flac"] {
        fs::write(folder.path().join(name), "an older show").unwrap();
    }

    let paths = record(
        &folder.path().join("show.{format}"),
        "flac",
        flac(),
        Rotation::default(),
        &sweep(1_000),
    );

    assert_eq!(paths, [folder.path().join("show (3).flac")]);
    for name in ["show.flac", "show (2).flac"] {
        let kept = fs::read_to_string(folder.path().join(name)).unwrap();
        assert_eq!(kept, "an older show");
    }
}

#[test]
fn a_folder_with_a_token_is_made() {
    let folder = tempfile::tempdir().unwrap();
    let template = folder.path().join("{date}/{format}/show");

    let paths = record(
        &template,
        "flac",
        flac(),
        Rotation::default(),
        &sweep(1_000),
    );
    let again = record(
        &template,
        "flac",
        flac(),
        Rotation::default(),
        &sweep(1_000),
    );

    let days = names(folder.path());
    assert_eq!(days[0].len(), "2026-12-27".len());
    assert_eq!(names(&folder.path().join(&days[0])), ["flac"]);
    assert!(paths[0].ends_with("flac/show.flac"));
    assert!(again[0].ends_with("flac/show (2).flac"), "{again:?}");
}

#[test]
fn a_recording_without_audio_makes_no_file() {
    let folder = tempfile::tempdir().unwrap();

    let paths = record(
        &folder.path().join("show"),
        "flac",
        flac(),
        Rotation::default(),
        &[],
    );

    assert!(paths.is_empty());
    assert!(names(folder.path()).is_empty());
}

/// Records until the thread stops, and gives the file and the error it stopped with.
fn failure(mut recording: Recording) -> (PathBuf, FileError) {
    let deadline = Instant::now() + WAIT;
    let pcm = sweep(4_800);
    while !recording.output.is_finished() {
        assert!(Instant::now() < deadline, "it never stopped");
        recording.pcm.push(&pcm);
        thread::sleep(Duration::from_millis(5));
    }
    match recording.stop().0.pop() {
        Some(FileStatus::Failed(path, err)) => (path, err),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_folder_that_is_not_there_is_an_error_and_is_not_made() {
    let folder = tempfile::tempdir().unwrap();
    let template = folder.path().join("USB stick/show.{format}");

    let failed = failure(Recording::start(&template, "flac", flac()));

    let path = folder.path().join("USB stick/show.flac");
    assert_eq!(failed, (path, FileError::Missing));
    assert!(names(folder.path()).is_empty());
}

#[test]
fn a_template_without_a_whole_folder_is_an_error() {
    let template = Path::new("show.{format}");

    let failed = failure(Recording::start(template, "flac", flac()));

    assert_eq!(failed, (template.to_owned(), FileError::Missing));
}

#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_written_to_is_an_error() {
    use std::os::unix::fs::PermissionsExt;

    let folder = tempfile::tempdir().unwrap();
    fs::set_permissions(folder.path(), fs::Permissions::from_mode(0o555)).unwrap();
    if File::create(folder.path().join("root can")).is_ok() {
        return;
    }

    let failed = failure(Recording::start(
        &folder.path().join("show"),
        "flac",
        flac(),
    ));

    assert_eq!(failed.1, FileError::NotWritable);
}

/// Waits until the file has audio in it.
fn wait_for_audio(recording: &mut Recording) -> PathBuf {
    recording.pcm.push(&sweep(2 * BLOCK_FRAMES));
    let path = match recording.files.recv_timeout(WAIT).unwrap() {
        FileStatus::Writing(path) => path,
        failed => panic!("{failed:?}"),
    };
    let deadline = Instant::now() + WAIT;
    while fs::metadata(&path).unwrap().len() < 1_000 {
        assert!(Instant::now() < deadline, "nothing was written");
        thread::sleep(Duration::from_millis(1));
    }
    path
}

/// Without the check, a recording would go on in a file that nobody can open.
#[cfg(unix)]
#[test]
fn a_folder_that_is_deleted_halfway_is_an_error() {
    let folder = tempfile::tempdir().unwrap();
    let shows = folder.path().join("shows");
    fs::create_dir(&shows).unwrap();
    let mut recording = Recording::start(&shows.join("show"), "flac", flac());
    let path = wait_for_audio(&mut recording);

    fs::remove_dir_all(&shows).unwrap();

    let (statuses, _) = recording.stop();
    assert_eq!(statuses, [FileStatus::Failed(path, FileError::Missing)]);
}

#[cfg(unix)]
#[test]
fn a_file_that_is_moved_halfway_gets_the_rest() {
    let folder = tempfile::tempdir().unwrap();
    let mut recording = Recording::start(&folder.path().join("show"), "flac", flac());
    let path = wait_for_audio(&mut recording);
    let moved = folder.path().join("moved.flac");

    fs::rename(path, &moved).unwrap();
    recording.pcm.push(&sweep(10_000));

    assert_eq!(recording.stop().0, []);
    assert_eq!(play(&moved).len(), 2 * (2 * BLOCK_FRAMES + 10_000));
    assert!(has_length(&moved));
}

/// What a disk that is not all right does.
#[derive(Clone)]
enum Trouble {
    /// Takes this many bytes, and then gives this error.
    FailsAfter(u64, ErrorKind),
    /// Takes everything, and fails when it has to be on the disk.
    FailsToSync(ErrorKind),
    /// Every write after this many bytes waits until the gate opens.
    HangsAfter(u64, Gate),
}

/// Closed until it is opened.
#[derive(Clone, Default)]
struct Gate(Arc<(Mutex<bool>, std::sync::Condvar)>);

impl Gate {
    fn open(&self) {
        *self.0.0.lock().unwrap() = true;
        self.0.1.notify_all();
    }

    fn wait(&self) {
        let is_open = self.0.0.lock().unwrap();
        drop(self.0.1.wait_while(is_open, |is_open| !*is_open).unwrap());
    }
}

/// Real files, on a disk with trouble.
struct TroubledDisk {
    trouble: Trouble,
    written: Arc<AtomicU64>,
}

impl TroubledDisk {
    fn new(trouble: Trouble) -> Self {
        Self {
            trouble,
            written: Arc::default(),
        }
    }
}

struct TroubledFile {
    file: File,
    trouble: Trouble,
    written: Arc<AtomicU64>,
}

impl Disk for TroubledDisk {
    fn create_folder(&mut self, path: &Path) -> io::Result<()> {
        fs::create_dir(path)
    }

    fn create_file(&mut self, path: &Path) -> io::Result<Box<dyn OutputFile>> {
        Ok(Box::new(TroubledFile {
            file: File::create_new(path)?,
            trouble: self.trouble.clone(),
            written: Arc::clone(&self.written),
        }))
    }
}

impl Write for TroubledFile {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.written.load(Ordering::Relaxed);
        let count = match &self.trouble {
            Trouble::FailsAfter(limit, kind) => match limit - written {
                0 => return Err((*kind).into()),
                room => bytes.len().min(room as usize),
            },
            Trouble::HangsAfter(limit, gate) if written >= *limit => {
                gate.wait();
                bytes.len()
            }
            _ => bytes.len(),
        };
        self.file.write_all(&bytes[..count])?;
        self.written.fetch_add(count as u64, Ordering::Relaxed);
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for TroubledFile {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.file.seek(position)
    }
}

impl OutputFile for TroubledFile {
    fn sync(&mut self) -> io::Result<()> {
        match self.trouble {
            Trouble::FailsToSync(kind) => Err(kind.into()),
            _ => Ok(()),
        }
    }
}

fn on_troubled_disk(trouble: Trouble) -> (Recording, TempDir) {
    let folder = tempfile::tempdir().unwrap();
    let recording = Recording::on(
        TroubledDisk::new(trouble),
        &folder.path().join("show"),
        flac(),
    );
    (recording, folder)
}

#[test]
fn what_is_written_before_the_disk_fails_plays() {
    for (kind, err) in [
        (ErrorKind::StorageFull, FileError::DiskFull),
        (ErrorKind::QuotaExceeded, FileError::DiskFull),
        (ErrorKind::FileTooLarge, FileError::TooLarge),
        // What a USB stick gives that is pulled out.
        (
            ErrorKind::Other,
            FileError::Failed("other error".to_owned()),
        ),
    ] {
        let (recording, _folder) = on_troubled_disk(Trouble::FailsAfter(100_000, kind));

        let (path, failed) = failure(recording);

        assert_eq!(failed, err);
        assert_eq!(fs::metadata(&path).unwrap().len(), 100_000);
        // Every push starts the same sweep again.
        let played = play(&path);
        let pcm = sweep(4_800).repeat(20);
        assert!(played.len() >= 2 * 4 * BLOCK_FRAMES, "{}", played.len());
        assert!(pcm.starts_with(&played));
    }
}

/// A network share can take everything, and only say at the end that it is full.
#[test]
fn an_error_at_the_end_of_a_file_is_not_lost() {
    let (mut recording, folder) = on_troubled_disk(Trouble::FailsToSync(ErrorKind::StorageFull));
    recording.pcm.push(&sweep(10_000));

    let (statuses, _) = recording.stop();

    let path = folder.path().join("show.flac");
    assert_eq!(
        statuses,
        [
            FileStatus::Writing(path.clone()),
            FileStatus::Failed(path, FileError::DiskFull)
        ]
    );
}

#[test]
fn nobody_waits_for_a_disk_that_hangs_and_the_file_is_complete_when_it_goes_on() {
    let gate = Gate::default();
    let (mut recording, folder) = on_troubled_disk(Trouble::HangsAfter(0, gate.clone()));
    let pcm = sweep(60_000);
    recording.pcm.push(&pcm);

    let started = Instant::now();
    drop(recording.encoder);
    recording.output.finish();
    let is_done = recording
        .output
        .wait_until(Instant::now() + Duration::from_millis(200));

    assert!(!is_done);
    assert!(started.elapsed() < WAIT / 2, "{:?}", started.elapsed());

    gate.open();
    assert!(recording.output.wait_until(Instant::now() + WAIT));
    let path = folder.path().join("show.flac");
    assert!(play(&path) == pcm);
    assert!(has_length(&path));
}

/// Says it has a low bitrate, which makes the ring to the sink small: 30 seconds of it, so 60 kB.
struct InASmallRing(FlacCodec);

impl Codec for InASmallRing {
    fn pcm_format(&self) -> PcmFormat {
        self.0.pcm_format()
    }

    fn bitrate_kbps(&self) -> u32 {
        16
    }

    fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<(), CodecError> {
        self.0.encode(pcm, out)
    }

    fn stream_headers(&self) -> Option<Arc<[u8]>> {
        self.0.stream_headers()
    }

    fn finish(&mut self, out: &mut Vec<u8>) -> Result<(), CodecError> {
        self.0.finish(out)
    }

    fn final_header(&self) -> Option<Vec<u8>> {
        self.0.final_header()
    }
}

#[test]
fn a_disk_that_hangs_too_long_costs_the_oldest_audio_which_is_counted() {
    let folder = tempfile::tempdir().unwrap();
    let gate = Gate::default();
    let mut recording = Recording::on(
        TroubledDisk::new(Trouble::HangsAfter(20_000, gate.clone())),
        &folder.path().join("show"),
        maker(|| Ok(InASmallRing(FlacCodec::new(FORMAT)?))),
    );
    let pcm = sweep(90_000);
    recording.pcm.push(&pcm);
    // The encoder doesn't wait for the disk: it is done with all of the audio while the disk hangs.
    drop(recording.encoder);
    gate.open();
    recording.output.finish();
    assert!(recording.output.wait_until(Instant::now() + WAIT));

    let status = recording.encoder_statuses.try_iter().last().unwrap();
    assert_eq!(status.seconds_encoded, 90_000.0 / 48_000.0);
    assert!(status.dropouts.net > 0);
    let path = folder.path().join("show.flac");
    let bytes = fs::metadata(&path).unwrap().len();
    assert_eq!(bytes, status.bytes - status.dropouts.net);
    let played = play(&path);
    assert!(!played.is_empty() && played.len() < pcm.len());
    assert!(pcm.ends_with(&played[played.len() - 2 * BLOCK_FRAMES..]));
    // It would have the length of audio that is not in the file.
    assert!(!has_length(&path));
}
