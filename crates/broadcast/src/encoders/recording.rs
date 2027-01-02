//! Encoders that write to files. They run like the ones that stream, with the thread of
//! [`FileOutput`] in the place of the stream.

use std::io;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

use streamline_core::routing::{Endpoint, port_row};
use streamline_core::toasts::Toast;
use streamline_db::encoder_configs::EncoderConfig;
use streamline_encode::{
    AacCodec, AacProgram, BitrateMode, ByteReader, Codec, Encoder, FlacCodec, MakeCodec, Mp3Codec,
    OpusCodec, PcmFormat, Rotation, StreamTags, VorbisCodec,
};
use streamline_stream::{FileError, FileOutput, FileStatus};
use tokio::runtime::Handle;

use super::{
    EncoderError, EncoderFailure, EncoderRunState, Encoders, MAX_ENCODERS, Sink, StartingEncoder,
    check, encoder_input, failed, lock,
};

const MEGABYTE: u64 = 1024 * 1024;

/// A recording.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordingConfig {
    pub encoder_id: String,
    /// What the messages for the user call it.
    pub name: String,
    /// The output that it hears, as in [`super::StreamConfig`].
    pub input: Endpoint,
    pub format: RecordingFormat,
    /// FLAC doesn't use it.
    pub bitrate_kbps: u32,
    pub sample_rate: u32,
    /// 1 or 2.
    pub channels: u16,
    /// Like `~/Music/show-{date}-{time}.{format}`.
    pub path_template: String,
    /// Starts a new file each time this much is recorded, counted from the start.
    pub rotate_every_minutes: Option<u32>,
    /// Starts a new file before one gets larger than this, in megabytes of 1,048,576 bytes. The
    /// database has no column for it yet, so a saved recording has none.
    pub rotate_every_megabytes: Option<NonZeroU32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingFormat {
    Mp3,
    Aac,
    OggVorbis,
    Opus,
    Flac,
}

impl RecordingFormat {
    const ALL: [Self; 5] = [
        Self::Mp3,
        Self::Aac,
        Self::OggVorbis,
        Self::Opus,
        Self::Flac,
    ];

    /// As the `encoder_configs` table has it.
    fn name(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::Aac => "aac",
            Self::OggVorbis => "ogg-vorbis",
            Self::Opus => "opus",
            Self::Flac => "flac",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::Aac => "aac",
            Self::OggVorbis => "ogg",
            Self::Opus => "opus",
            Self::Flac => "flac",
        }
    }
}

impl RecordingConfig {
    /// `None` for a row that isn't a recording, or is one in a format that we don't know.
    pub fn from_row(row: EncoderConfig) -> Option<Self> {
        if row.kind != "file" {
            return None;
        }
        let format = RecordingFormat::ALL
            .into_iter()
            .find(|format| format.name() == row.format)?;
        Some(Self {
            input: encoder_input(&row),
            encoder_id: row.id,
            name: row.name,
            format,
            bitrate_kbps: row.bitrate_kbps,
            sample_rate: row.sample_rate,
            channels: row.channels,
            path_template: row.path_template.unwrap_or_default(),
            rotate_every_minutes: row.rotate_every_minutes,
            rotate_every_megabytes: None,
        })
    }

    /// The row in the `encoder_configs` table.
    pub fn row(&self) -> EncoderConfig {
        EncoderConfig {
            id: self.encoder_id.clone(),
            name: self.name.clone(),
            kind: "file".to_owned(),
            format: self.format.name().to_owned(),
            bitrate_kbps: self.bitrate_kbps,
            sample_rate: self.sample_rate,
            channels: self.channels,
            input: port_row(&self.input),
            host: None,
            port: None,
            tls: false,
            mount: None,
            username: None,
            password_ref: None,
            public_listing: false,
            stream_name: None,
            description: None,
            genre: None,
            url: None,
            path_template: Some(self.path_template.clone()),
            rotate_every_minutes: self.rotate_every_minutes,
            auto_start: false,
            last_started_at: None,
        }
    }

    fn rotation(&self) -> Rotation {
        Rotation {
            every: self
                .rotate_every_minutes
                .map(|minutes| Duration::from_secs(60 * u64::from(minutes))),
            max_bytes: self
                .rotate_every_megabytes
                .map(|megabytes| u64::from(megabytes.get()) * MEGABYTE),
        }
    }

    fn codec_maker(&self, aac_program: AacProgram, runtime: Handle) -> MakeCodec {
        let (format, bitrate_kbps) = (self.format, self.bitrate_kbps);
        let pcm_format = PcmFormat {
            sample_rate: self.sample_rate,
            channels: usize::from(self.channels),
        };
        Box::new(move || {
            let codec: Box<dyn Codec> = match format {
                RecordingFormat::Mp3 => Box::new(Mp3Codec::for_file(
                    bitrate_kbps,
                    BitrateMode::Constant,
                    pcm_format,
                )?),
                RecordingFormat::Aac => Box::new(AacCodec::new(
                    bitrate_kbps,
                    pcm_format,
                    aac_program.clone(),
                    runtime.clone(),
                )?),
                RecordingFormat::OggVorbis => Box::new(VorbisCodec::new(
                    bitrate_kbps,
                    pcm_format,
                    StreamTags::default(),
                )?),
                RecordingFormat::Opus => Box::new(OpusCodec::new(
                    bitrate_kbps,
                    pcm_format,
                    StreamTags::default(),
                )?),
                RecordingFormat::Flac => Box::new(FlacCodec::new(pcm_format)?),
            };
            Ok(codec)
        })
    }
}

impl From<&FileError> for EncoderFailure {
    fn from(error: &FileError) -> Self {
        match error {
            FileError::Missing => Self::FileMissing,
            FileError::NotWritable => Self::FileNotWritable,
            FileError::DiskFull => Self::DiskFull,
            FileError::TooLarge => Self::FileTooLarge,
            FileError::Failed(_) => Self::FileFailed,
        }
    }
}

pub(super) type OnFile = Box<dyn FnMut(FileStatus) + Send>;

impl Encoders {
    /// Starts a recording, in place of what runs under its id. Whether it can write its file shows
    /// in the status, and an error in a toast too.
    pub fn start_recording(self: &Arc<Self>, config: RecordingConfig) -> Result<(), EncoderError> {
        let extension = config.format.extension();
        let template = config.path_template.clone();
        self.start_recording_with(config, move |reader, on_file| {
            FileOutput::start(template, extension, reader, on_file)
        })
    }

    pub(super) fn start_recording_with(
        self: &Arc<Self>,
        config: RecordingConfig,
        start_output: impl FnOnce(ByteReader, OnFile) -> io::Result<FileOutput>,
    ) -> Result<(), EncoderError> {
        check(&config.row())?;
        if self.lock().unfinished_files().len() >= MAX_ENCODERS as usize {
            return Err(failed("too many recordings still wait for a disk"));
        }
        let encoder_id = config.encoder_id.clone();
        let encoders = Arc::downgrade(self);
        let codec_maker = config.codec_maker(self.aac_program.clone(), self.runtime.clone());
        let starting = StartingEncoder {
            encoder_id: config.encoder_id.clone(),
            name: config.name.clone(),
            input: config.input.clone(),
        };
        self.launch(
            starting,
            None,
            |on_status| Encoder::start_files(codec_maker, config.rotation(), on_status),
            |run, reader, _| {
                let on_file = move |status| {
                    if let Some(encoders) = encoders.upgrade() {
                        encoders.on_file(&encoder_id, run, status);
                    }
                };
                let output = start_output(reader, Box::new(on_file))?;
                Ok(Sink::Files(Arc::new(output)))
            },
        )
    }

    /// Whether a recording runs. One that failed takes a moment to stop, and doesn't count.
    pub fn is_recording(&self) -> bool {
        lock(&self.runs).values().any(|current| {
            current.server.is_none() && current.status.state != EncoderRunState::Failed
        })
    }

    /// Runs on the thread that writes the files. A run that was stopped can still fail, at the last
    /// bytes of its file, and the user has to know that too.
    fn on_file(self: &Arc<Self>, encoder_id: &str, run: u64, status: FileStatus) {
        match status {
            FileStatus::Writing(path) => {
                tracing::info!(encoder_id, path = %path.display(), "recording to a file");
                self.report(encoder_id, run, |current| {
                    let view = &mut current.status;
                    if view.state == EncoderRunState::Connecting {
                        view.state = EncoderRunState::Live;
                        view.has_been_live = true;
                    }
                });
            }
            FileStatus::Failed {
                path,
                error,
                has_output,
            } => {
                let path = path.display().to_string();
                tracing::error!(encoder_id, path, %error, "the recording stopped");
                let message_key = match &error {
                    FileError::Missing => "recording_stopped_missing",
                    FileError::NotWritable => "recording_stopped_not_writable",
                    FileError::DiskFull if has_output => "recording_stopped_disk_full",
                    FileError::DiskFull => "recording_stopped_no_room",
                    FileError::TooLarge => "recording_stopped_too_large",
                    FileError::Failed(_) => "recording_stopped_failed",
                };
                self.toasts
                    .raise(Toast::error(message_key).param("file", path));
                self.report(encoder_id, run, |current| {
                    current.status.fail((&error).into())
                });
                let encoders = Arc::clone(self);
                let encoder_id = encoder_id.to_owned();
                self.runtime
                    .spawn_blocking(move || encoders.stop_run(&encoder_id, run));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{ErrorKind, Seek, SeekFrom, Write};
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, mpsc};
    use std::thread;
    use std::time::Instant;

    use serde_json::{Value, json};
    use streamline_core::routing::OUT;
    use streamline_stream::{Disk, OutputFile};
    use streamline_test_ffmpeg::{Fake, fake_frames};
    use tempfile::TempDir;

    use super::super::FILES_WAIT;
    use super::*;
    use crate::test_host::{
        Host, SOURCE_TIMEOUT, config, fake_icecast, host, host_with_aac, open_toasts, status,
    };

    /// The most that closing the app gives the encoders.
    const QUIT_WAIT: Duration = streamline_core::lifecycle::ShutdownStage::Encoders.timeout();

    fn recording(folder: &Path, format: RecordingFormat) -> RecordingConfig {
        RecordingConfig {
            encoder_id: "recording".to_owned(),
            name: "Recording".to_owned(),
            input: Endpoint::master(),
            format,
            bitrate_kbps: 128,
            sample_rate: 48_000,
            channels: 2,
            path_template: folder.join("show.{format}").to_str().unwrap().to_owned(),
            rotate_every_minutes: None,
            rotate_every_megabytes: None,
        }
    }

    fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_for_state(host: &Host, state: &str) {
        wait_until(state, || status(&host.store, "recording")["state"] == state);
    }

    /// Whether the header of the FLAC file has its length, which only the end of a recording knows.
    fn is_complete(path: &Path) -> bool {
        fs::read(path).unwrap()[22..26] != [0; 4]
    }

    /// Takes everything at once, fails or hangs at every write, or fails once everything is written.
    #[derive(Clone)]
    enum TestDisk {
        TakesAll,
        Fails(ErrorKind),
        FailsAtTheEnd(ErrorKind),
        /// Until the sender is gone.
        Hangs(Arc<Mutex<mpsc::Receiver<()>>>),
    }

    impl TestDisk {
        fn hanging() -> (mpsc::Sender<()>, Self) {
            let (release, released) = mpsc::channel();
            (release, Self::Hangs(Arc::new(Mutex::new(released))))
        }
    }

    impl Disk for TestDisk {
        fn create_folder(&mut self, _path: &Path) -> io::Result<()> {
            Ok(())
        }

        fn create_file(&mut self, _path: &Path) -> io::Result<Box<dyn OutputFile>> {
            Ok(Box::new(self.clone()))
        }
    }

    impl Write for TestDisk {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            match self {
                Self::Fails(kind) => Err((*kind).into()),
                Self::Hangs(released) => {
                    let _ = released.lock().unwrap().recv();
                    Ok(bytes.len())
                }
                Self::TakesAll | Self::FailsAtTheEnd(_) => Ok(bytes.len()),
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Seek for TestDisk {
        fn seek(&mut self, _position: SeekFrom) -> io::Result<u64> {
            Ok(0)
        }
    }

    impl OutputFile for TestDisk {
        fn is_empty(&self) -> io::Result<bool> {
            Ok(matches!(self, Self::Fails(_)))
        }

        fn remove(&mut self) -> io::Result<()> {
            Ok(())
        }

        fn sync(&mut self) -> io::Result<()> {
            match self {
                Self::FailsAtTheEnd(kind) => Err((*kind).into()),
                _ => Ok(()),
            }
        }
    }

    fn start_on(host: &Host, disk: TestDisk, config: RecordingConfig) -> Result<(), EncoderError> {
        let extension = config.format.extension();
        let template = config.path_template.clone();
        host.encoders
            .start_recording_with(config, move |reader, on_file| {
                FileOutput::start_on(disk, template, extension, reader, on_file)
            })
    }

    #[test]
    fn a_recording_is_written_until_it_is_stopped_and_is_never_on_air() {
        let host = host();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("show.flac");

        host.encoders
            .start_recording(recording(folder.path(), RecordingFormat::Flac))
            .unwrap();
        wait_for_state(&host, "live");
        wait_until("a status with bytes", || {
            status(&host.store, "recording")["bytes"].as_u64() > Some(0)
        });

        assert!(!host.on_air.is_on_air());
        assert!(!is_complete(&path));

        host.encoders.stop("recording");

        let status = status(&host.store, "recording");
        assert_eq!(status["state"], "stopped");
        assert_eq!(status["lastError"], Value::Null);
        assert_eq!(status["bitrateKbps"], 2_304);
        assert!(is_complete(&path));
        assert!(host.tap_ids().is_empty());
        assert_eq!(open_toasts(&host.store), json!([]));
    }

    #[test]
    fn it_records_from_the_start_of_a_recording_until_that_stops_or_fails() {
        let host = host();
        let folder = tempfile::tempdir().unwrap();
        let config = |encoder_id: &str| RecordingConfig {
            encoder_id: encoder_id.to_owned(),
            ..recording(folder.path(), RecordingFormat::Flac)
        };
        assert!(!host.encoders.is_recording());

        let (release, disk) = BadDisk::hanging();
        start_on(&host, disk, config("fails")).unwrap();
        assert!(host.encoders.is_recording());
        host.encoders.start_recording(config("stops")).unwrap();
        host.encoders.report("fails", 0, |current| {
            current.status.fail(EncoderFailure::DiskFull);
        });
        assert!(host.encoders.is_recording());
        host.encoders.stop("stops");

        assert!(host.encoders.is_running("fails"), "it has yet to stop");
        assert!(!host.encoders.is_recording());
        drop(release);
    }

    #[test]
    fn a_stream_is_no_recording() {
        let host = host();
        host.store_password(host.port, "hackme");
        host.start_and_wait(config(host.port, "/live"), None)
            .unwrap();
        wait_until("on air", || host.on_air.is_on_air());

        assert!(!host.encoders.is_recording());
    }

    #[test]
    fn every_format_is_recorded() {
        let ffmpeg = Fake::new(&["encode"]);
        let host = host_with_aac(AacProgram::at(ffmpeg.path()));
        let folder = tempfile::tempdir().unwrap();

        for format in RecordingFormat::ALL {
            host.encoders
                .start_recording(RecordingConfig {
                    encoder_id: format.name().to_owned(),
                    ..recording(folder.path(), format)
                })
                .unwrap();
        }
        for format in RecordingFormat::ALL {
            wait_until(format.name(), || {
                status(&host.store, format.name())["state"] == "live"
            });
        }
        host.encoders.stop_all();

        for (extension, start) in [
            ("mp3", &b"\xFF"[..]),
            ("aac", b"\xFF\xF1"),
            ("ogg", b"OggS"),
            ("opus", b"OggS"),
            ("flac", b"fLaC"),
        ] {
            let path = folder.path().join(format!("show.{extension}"));
            assert!(fs::read(&path).unwrap().starts_with(start), "{extension}");
        }
    }

    #[test]
    fn an_aac_recording_goes_on_in_its_file_after_a_crash_of_the_program() {
        let ffmpeg = Fake::new(&["crash-after 20", "encode"]);
        let host = host_with_aac(AacProgram::at(ffmpeg.path()));
        let folder = tempfile::tempdir().unwrap();

        host.encoders
            .start_recording(recording(folder.path(), RecordingFormat::Aac))
            .unwrap();
        wait_until("audio after the crash", || {
            status(&host.store, "recording")["secondsEncoded"].as_f64() > Some(1.5)
        });
        assert_eq!(status(&host.store, "recording")["state"], "live");
        assert!(status(&host.store, "recording")["dropoutsPcm"].as_u64() > Some(0));
        host.encoders.stop("recording");

        let files = fs::read_dir(folder.path()).unwrap().count();
        assert_eq!(files, 1);
        let frames = fake_frames(&fs::read(folder.path().join("show.aac")).unwrap());
        let numbers: Vec<u32> = frames.iter().map(|frame| frame.number).collect();
        let after_the_crash = numbers.len() as u32 - 20;
        assert!(after_the_crash > 20);
        assert_eq!(numbers, Vec::from_iter((0..20).chain(0..after_the_crash)));
    }

    /// The tries come after 0, 1 and 2 seconds.
    #[test]
    fn an_aac_recording_stays_open_while_its_program_keeps_crashing() {
        let ffmpeg = Fake::new(&["crash-after 20", "crash-after 0", "crash-after 0", "encode"]);
        let host = host_with_aac(AacProgram::at(ffmpeg.path()));
        let folder = tempfile::tempdir().unwrap();

        host.encoders
            .start_recording(recording(folder.path(), RecordingFormat::Aac))
            .unwrap();
        wait_for_state(&host, "reconnecting");
        let recovering = status(&host.store, "recording");
        assert_eq!(recovering["lastError"], "aacFailed");
        assert!(!host.on_air.is_on_air());
        assert!(host.encoders.is_recording());
        wait_for_state(&host, "live");
        assert_eq!(status(&host.store, "recording")["lastError"], Value::Null);
        assert_eq!(ffmpeg.starts().len(), 4);
        host.encoders.stop("recording");

        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
        let frames = fake_frames(&fs::read(folder.path().join("show.aac")).unwrap());
        let numbers: Vec<u32> = frames.iter().map(|frame| frame.number).collect();
        let after_the_gap = numbers.len() as u32 - 20;
        assert!(after_the_gap > 20);
        assert_eq!(numbers, Vec::from_iter((0..20).chain(0..after_the_gap)));
        assert_eq!(open_toasts(&host.store), json!([]));
    }

    /// Each of them holds its encoder up for a second. The disk takes no time, because a slow one
    /// gets 2 seconds more.
    #[test]
    fn quitting_does_not_add_up_the_programs_that_go_on() {
        let ffmpeg = Fake::new(&["never-ends"]);
        let host = host_with_aac(AacProgram::at(ffmpeg.path()));
        let folder = tempfile::tempdir().unwrap();
        for number in 0..5 {
            let config = RecordingConfig {
                encoder_id: format!("recording-{number}"),
                ..recording(folder.path(), RecordingFormat::Aac)
            };
            start_on(&host, TestDisk::TakesAll, config).unwrap();
        }
        wait_until("all of them", || ffmpeg.starts().len() == 5);

        let quitting = Instant::now();
        host.encoders.stop_all();

        assert!(quitting.elapsed() < QUIT_WAIT, "{:?}", quitting.elapsed());
    }

    #[test]
    fn a_new_start_of_a_recording_goes_on_in_another_file() {
        let host = host();
        let folder = tempfile::tempdir().unwrap();
        let config = recording(folder.path(), RecordingFormat::Flac);
        host.encoders.start_recording(config.clone()).unwrap();
        wait_for_state(&host, "live");

        host.encoders.start_recording(config).unwrap();
        wait_for_state(&host, "live");
        host.encoders.stop_all();

        for name in ["show.flac", "show (2).flac"] {
            assert!(is_complete(&folder.path().join(name)), "{name}");
        }
    }

    fn assert_stopped(host: &Host, failure: &str, message_key: &str, file: &Path) {
        wait_until("the recording to stop", || {
            !host.encoders.is_running("recording") && host.tap_ids().is_empty()
        });
        let status = status(&host.store, "recording");
        assert_eq!(status["state"], "failed");
        assert_eq!(status["lastError"], failure);
        let open = open_toasts(&host.store);
        assert_eq!(open.as_array().unwrap().len(), 1, "{open}");
        assert_eq!(open[0]["kind"], "error");
        assert_eq!(open[0]["messageKey"], message_key);
        assert_eq!(open[0]["params"], json!({ "file": file }));
        for messages in [
            include_str!("../../../../apps/desktop/ui/messages/en.json"),
            include_str!("../../../../apps/desktop/ui/messages/nl.json"),
        ] {
            let messages: Value = serde_json::from_str(messages).unwrap();
            let message = messages[message_key].as_str().unwrap();
            assert!(message.contains("{file}"), "{message}");
        }
    }

    #[test]
    fn a_folder_that_is_not_there_stops_the_recording_with_a_toast() {
        let host = host();
        let folder = tempfile::tempdir().unwrap();
        let missing = folder.path().join("USB stick");

        host.encoders
            .start_recording(recording(&missing, RecordingFormat::Mp3))
            .unwrap();

        assert_stopped(
            &host,
            "fileMissing",
            "recording_stopped_missing",
            &missing.join("show.mp3"),
        );
    }

    #[test]
    fn a_disk_that_fails_stops_the_recording_with_a_toast_of_its_own() {
        for (kind, failure, message_key) in [
            (
                ErrorKind::PermissionDenied,
                "fileNotWritable",
                "recording_stopped_not_writable",
            ),
            (
                ErrorKind::StorageFull,
                "diskFull",
                "recording_stopped_no_room",
            ),
            (
                ErrorKind::FileTooLarge,
                "fileTooLarge",
                "recording_stopped_too_large",
            ),
            (ErrorKind::Other, "fileFailed", "recording_stopped_failed"),
        ] {
            let host = host();
            let folder = PathBuf::from(if cfg!(windows) { r"C:\" } else { "/" });

            let config = recording(&folder, RecordingFormat::Flac);
            start_on(&host, TestDisk::Fails(kind), config).unwrap();

            assert_stopped(&host, failure, message_key, &folder.join("show.flac"));
        }
    }

    #[test]
    fn an_error_in_the_last_bytes_after_a_stop_still_gives_a_toast() {
        let host = host();
        let folder = tempfile::tempdir().unwrap();
        let config = recording(folder.path(), RecordingFormat::Flac);
        start_on(
            &host,
            TestDisk::FailsAtTheEnd(ErrorKind::StorageFull),
            config,
        )
        .unwrap();
        wait_for_state(&host, "live");

        host.encoders.stop("recording");

        assert_eq!(status(&host.store, "recording")["state"], "stopped");
        let open = open_toasts(&host.store);
        assert_eq!(
            open[0]["messageKey"], "recording_stopped_disk_full",
            "{open}"
        );
    }

    fn hanging_recording(host: &Host, encoder_id: &str) -> (mpsc::Sender<()>, TempDir) {
        let (release, disk) = TestDisk::hanging();
        let folder = tempfile::tempdir().unwrap();
        let config = RecordingConfig {
            encoder_id: encoder_id.to_owned(),
            ..recording(folder.path(), RecordingFormat::Flac)
        };
        start_on(host, disk, config).unwrap();
        wait_until("the first write", || {
            status(&host.store, encoder_id)["state"] == "live"
        });
        (release, folder)
    }

    #[test]
    fn a_disk_that_hangs_holds_up_no_stop_for_ever() {
        let host = host();
        let (_release, _folder) = hanging_recording(&host, "recording");

        let started = Instant::now();
        host.encoders.stop("recording");

        assert!(started.elapsed() >= FILES_WAIT);
        assert!(
            started.elapsed() < 2 * FILES_WAIT,
            "{:?}",
            started.elapsed()
        );
        assert_eq!(status(&host.store, "recording")["state"], "stopped");
    }

    #[test]
    fn disks_that_hang_hold_up_no_quit_and_no_stream() {
        let host = host();
        let _hanging = ["one", "two", "three"].map(|id| hanging_recording(&host, id));
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");
        host.store_password(port, "hackme");
        host.start(config(port, "/live")).unwrap();
        let source = sources.recv_timeout(SOURCE_TIMEOUT).unwrap();
        wait_until("on air", || host.on_air.is_on_air());

        let encoders = Arc::clone(&host.encoders);
        let started = Instant::now();
        let quit = thread::spawn(move || encoders.stop_all());

        assert!(source.hung_up());
        assert!(started.elapsed() < FILES_WAIT, "{:?}", started.elapsed());
        quit.join().unwrap();
        assert!(started.elapsed() < QUIT_WAIT, "{:?}", started.elapsed());
    }

    /// A stop that is still busy when the app closes.
    #[test]
    fn a_quit_waits_for_the_file_of_a_recording_that_was_just_stopped() {
        let host = host();
        let (release, _folder) = hanging_recording(&host, "recording");
        let encoders = Arc::clone(&host.encoders);
        let stop = thread::spawn(move || encoders.stop("recording"));
        wait_for_state(&host, "stopped");

        let encoders = Arc::clone(&host.encoders);
        let quit = thread::spawn(move || encoders.stop_all());
        thread::sleep(Duration::from_millis(100));

        assert!(!quit.is_finished());
        drop(release);
        quit.join().unwrap();
        stop.join().unwrap();
        assert!(host.encoders.lock().unfinished_files().is_empty());
    }

    #[test]
    fn no_recording_starts_while_too_many_wait_for_a_disk() {
        let host = host();
        let mut hanging = Vec::new();
        for _ in 0..MAX_ENCODERS {
            // Each one replaces the last, whose file stays behind.
            hanging.push(hanging_recording(&host, "recording"));
        }
        let one_more = |host: &Host| {
            let folder = tempfile::tempdir().unwrap();
            host.encoders
                .start_recording(recording(folder.path(), RecordingFormat::Flac))
        };
        assert_eq!(one_more(&host), Ok(()), "the last one still ran");

        assert!(matches!(one_more(&host), Err(EncoderError::Failed { .. })));

        hanging.clear();
        wait_until("the disks to go on", || {
            host.encoders.lock().unfinished_files().is_empty()
        });
        assert_eq!(one_more(&host), Ok(()));
    }

    #[test]
    fn the_config_is_checked_per_field_before_anything_starts() {
        let host = host();

        let refused = host.encoders.start_recording(RecordingConfig {
            encoder_id: String::new(),
            bitrate_kbps: 33,
            path_template: " ".to_owned(),
            rotate_every_minutes: Some(0),
            ..recording(Path::new("/"), RecordingFormat::Mp3)
        });

        assert_eq!(
            serde_json::to_value(refused.unwrap_err()).unwrap(),
            json!({"kind": "invalid", "fields": [
                {"field": "encoderId", "error": {"kind": "invalidEncoderId"}},
                {"field": "bitrateKbps", "error": {"kind": "unsupportedBitrate", "value": 33}},
                {"field": "pathTemplate", "error": {"kind": "missingPathTemplate"}},
                {"field": "rotateEveryMinutes", "error": {"kind": "invalidRotation"}}
            ]})
        );
    }

    #[test]
    fn a_recording_comes_back_from_its_row() {
        for format in RecordingFormat::ALL {
            let config = RecordingConfig {
                input: "node:gain"
                    .parse()
                    .map(|node| Endpoint::new(node, OUT))
                    .unwrap(),
                rotate_every_minutes: Some(60),
                ..recording(Path::new("/recordings"), format)
            };

            let row = config.row();

            assert_eq!(row.name, "Recording");
            assert_eq!(RecordingConfig::from_row(row), Some(config));
        }
    }

    #[test]
    fn a_row_that_is_no_recording_or_has_no_encoder_is_none() {
        let row = recording(Path::new("/recordings"), RecordingFormat::Mp3).row();

        for (kind, format) in [("icecast", "mp3"), ("file", "wma")] {
            let row = EncoderConfig {
                kind: kind.to_owned(),
                format: format.to_owned(),
                ..row.clone()
            };
            assert_eq!(RecordingConfig::from_row(row), None, "{kind} {format}");
        }
    }

    #[test]
    fn the_limits_of_a_file_are_in_minutes_and_megabytes() {
        let config = RecordingConfig {
            rotate_every_minutes: Some(90),
            rotate_every_megabytes: NonZeroU32::new(4_096),
            ..recording(Path::new("/recordings"), RecordingFormat::Flac)
        };

        assert_eq!(
            config.rotation(),
            Rotation {
                every: Some(Duration::from_secs(5_400)),
                max_bytes: Some(4_294_967_296),
            }
        );
    }
}
