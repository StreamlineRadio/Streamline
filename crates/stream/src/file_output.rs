//! Writes the output of an encoder to files, on a thread of its own. A disk can be slow or hang, and
//! nothing else waits for it: the audio waits in the byte ring of the encoder, which drops the
//! oldest when it is full and counts that.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use jiff::ZonedDateTime;
use streamline_encode::ByteReader;

use crate::path_template::FilePath;

/// How often the thread looks for new output.
const POLL: Duration = Duration::from_millis(20);
/// How often what is written has to get to the disk. A full disk, or a drive that was pulled out,
/// can stay unnoticed until then. It is also the most audio that a power cut takes.
const SYNC_INTERVAL: Duration = Duration::from_secs(5);

/// Why a recording stopped. What was written before that stays and plays.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FileError {
    /// The template names no folder, the folder isn't there, or the file was deleted.
    #[error("the folder or the file isn't there")]
    Missing,
    #[error("no permission to write there")]
    NotWritable,
    #[error("the disk is full")]
    DiskFull,
    /// Some drives, like most USB sticks, take 4 GB at most.
    #[error("the drive doesn't take a file this large")]
    TooLarge,
    /// The drive or the network share failed or is gone.
    #[error("file error: {0}")]
    Failed(String),
}

impl From<io::Error> for FileError {
    fn from(err: io::Error) -> Self {
        match err.kind() {
            ErrorKind::NotFound | ErrorKind::NotADirectory => Self::Missing,
            ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => Self::NotWritable,
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => Self::DiskFull,
            ErrorKind::FileTooLarge => Self::TooLarge,
            _ => Self::Failed(err.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileStatus {
    /// A file was started.
    Writing(PathBuf),
    /// The recording stopped at this file. Nothing more is written.
    Failed(PathBuf, FileError),
}

/// The file system, or what a test puts in its place.
pub trait Disk: Send + 'static {
    /// Makes a folder in one that is there. One that is there already is fine.
    fn create_folder(&mut self, path: &Path) -> io::Result<()>;

    /// Makes a file, and fails with [`ErrorKind::AlreadyExists`] when there is one.
    fn create_file(&mut self, path: &Path) -> io::Result<Box<dyn OutputFile>>;
}

pub trait OutputFile: Write + Seek + Send {
    /// Waits until everything that was written is on the disk.
    fn sync(&mut self) -> io::Result<()>;
}

struct RealDisk;

impl Disk for RealDisk {
    fn create_folder(&mut self, path: &Path) -> io::Result<()> {
        match fs::create_dir(path) {
            Err(err) if err.kind() == ErrorKind::AlreadyExists => Ok(()),
            created => created,
        }
    }

    fn create_file(&mut self, path: &Path) -> io::Result<Box<dyn OutputFile>> {
        let file = OpenOptions::new().write(true).create_new(true).open(path)?;
        Ok(Box::new(RealFile {
            file,
            path: path.to_owned(),
        }))
    }
}

struct RealFile {
    file: File,
    path: PathBuf,
}

impl Write for RealFile {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.file.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Seek for RealFile {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.file.seek(position)
    }
}

impl OutputFile for RealFile {
    fn sync(&mut self) -> io::Result<()> {
        match self.file.sync_data() {
            // Some network shares have no such thing.
            Err(err) if matches!(err.kind(), ErrorKind::Unsupported | ErrorKind::InvalidInput) => {}
            synced => synced?,
        }
        if self.is_deleted()? {
            return Err(ErrorKind::NotFound.into());
        }
        Ok(())
    }
}

impl RealFile {
    /// Writing to a file that was deleted goes well, and nobody ever sees it back.
    fn is_deleted(&self) -> io::Result<bool> {
        if self.path.try_exists()? {
            return Ok(false);
        }
        // One that was only moved goes on.
        #[cfg(unix)]
        let has_a_name = std::os::unix::fs::MetadataExt::nlink(&self.file.metadata()?) > 0;
        #[cfg(not(unix))]
        let has_a_name = false;
        Ok(!has_a_name)
    }
}

/// The thread that writes the files of one encoder. Dropping it lets the thread finish on its own,
/// see [`FileOutput::finish`].
pub struct FileOutput {
    encoder_is_done: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl FileOutput {
    /// Starts the thread. `reader` comes from an encoder that writes files, `template` is a path
    /// template, and `extension` the one of the format.
    ///
    /// The first file is made when the encoder has its first output, and each next one when the
    /// encoder starts it. A file that exists already is never touched: the new one gets a number
    /// after its name. `on_status` runs on the thread. After [`FileStatus::Failed`] it ends.
    pub fn start(
        template: String,
        extension: &'static str,
        reader: ByteReader,
        on_status: impl FnMut(FileStatus) + Send + 'static,
    ) -> io::Result<Self> {
        Self::start_on(RealDisk, template, extension, reader, on_status)
    }

    /// [`FileOutput::start`] on another disk, for tests with one that fails or hangs.
    pub fn start_on(
        disk: impl Disk,
        template: String,
        extension: &'static str,
        reader: ByteReader,
        mut on_status: impl FnMut(FileStatus) + Send + 'static,
    ) -> io::Result<Self> {
        let encoder_is_done = Arc::new(AtomicBool::new(false));
        let mut recorder = Recorder {
            disk,
            template,
            extension,
            reader,
            encoder_is_done: Arc::clone(&encoder_is_done),
            path: PathBuf::new(),
            file: None,
        };
        let thread = thread::Builder::new()
            .name("file-output".into())
            .spawn(move || {
                if let Err(err) = recorder.record(&mut on_status) {
                    on_status(FileStatus::Failed(recorder.path, err));
                }
            })?;
        Ok(Self {
            encoder_is_done,
            thread,
        })
    }

    /// Call it when the encoder is dropped. The thread writes what is left, completes the last file
    /// and ends. This doesn't wait for that, see [`FileOutput::wait_until`].
    pub fn finish(&self) {
        self.encoder_is_done.store(true, Ordering::Release);
    }

    pub fn is_finished(&self) -> bool {
        self.thread.is_finished()
    }

    /// Waits for the thread to end, but not after `deadline`: a write to a disk that hangs can't be
    /// stopped. Returns whether it ended.
    pub fn wait_until(&self, deadline: Instant) -> bool {
        while !self.is_finished() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            thread::sleep(left.min(Duration::from_millis(5)));
        }
        true
    }
}

impl Drop for FileOutput {
    fn drop(&mut self) {
        self.finish();
    }
}

struct Recorder<D> {
    disk: D,
    template: String,
    extension: &'static str,
    reader: ByteReader,
    encoder_is_done: Arc<AtomicBool>,
    /// The path of the last file that was made or tried.
    path: PathBuf,
    file: Option<OpenFile>,
}

struct OpenFile {
    file: Box<dyn OutputFile>,
    synced_at: Instant,
}

impl<D: Disk> Recorder<D> {
    fn record(&mut self, on_status: &mut impl FnMut(FileStatus)) -> Result<(), FileError> {
        loop {
            // Read first: once it is set, everything is in the ring.
            let encoder_is_done = self.encoder_is_done.load(Ordering::Acquire);
            while let Some(bytes) = self.reader.pop() {
                let open = match &mut self.file {
                    Some(open) => open,
                    None => {
                        let file = self.create_file()?;
                        on_status(FileStatus::Writing(self.path.clone()));
                        self.file.insert(OpenFile {
                            file,
                            synced_at: Instant::now(),
                        })
                    }
                };
                open.file.write_all(&bytes)?;
                open.sync_if_due()?;
            }
            let final_header = self.reader.final_header().map(<[u8]>::to_vec);
            if self.reader.next_file() {
                self.complete_file(final_header)?;
            } else if encoder_is_done {
                return self.complete_file(final_header);
            } else {
                thread::sleep(POLL);
            }
        }
    }

    fn create_file(&mut self) -> Result<Box<dyn OutputFile>, FileError> {
        self.path = PathBuf::from(&self.template);
        let now = ZonedDateTime::now().datetime();
        let file_path =
            FilePath::new(&self.template, self.extension, now).ok_or(FileError::Missing)?;
        self.path = file_path.numbered(1);
        let mut folder = file_path.folder.clone();
        for subfolder in &file_path.subfolders {
            folder.push(subfolder);
            self.disk.create_folder(&folder)?;
        }
        let mut number = 1;
        loop {
            match self.disk.create_file(&self.path) {
                Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                    number += 1;
                    self.path = file_path.numbered(number);
                }
                created => return Ok(created?),
            }
        }
    }

    fn complete_file(&mut self, final_header: Option<Vec<u8>>) -> Result<(), FileError> {
        let Some(OpenFile { mut file, .. }) = self.file.take() else {
            return Ok(());
        };
        if let Some(final_header) = final_header {
            file.seek(SeekFrom::Start(0))?;
            file.write_all(&final_header)?;
        }
        Ok(file.sync()?)
    }
}

impl OpenFile {
    fn sync_if_due(&mut self) -> io::Result<()> {
        if self.synced_at.elapsed() >= SYNC_INTERVAL {
            self.file.sync()?;
            self.synced_at = Instant::now();
        }
        Ok(())
    }
}
