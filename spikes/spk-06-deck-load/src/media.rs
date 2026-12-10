//! Where the bench reads its files from: the real disk, or a simulated slow disk or share.

use std::collections::hash_map::DefaultHasher;
use std::fs::{File, OpenOptions};
use std::hash::{Hash, Hasher};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::Arc;

use symphonia::core::io::MediaSource;

use crate::simdisk::SimDisk;

pub enum Storage {
    /// The disk the files are on. Cold reads come from evicting the files from the page cache.
    Disk,
    /// A simulated disk or share. The real files stay cached; the simulation adds the delays.
    Sim(Arc<SimDisk>),
}

impl Storage {
    pub fn label(&self) -> &'static str {
        match self {
            Storage::Disk => "disk",
            Storage::Sim(disk) => disk.profile.name,
        }
    }

    /// Opens a file the way a deck does. `file_id` names the file in the simulated cache.
    pub fn open(&self, path: &Path, file_id: u64) -> io::Result<Box<dyn MediaSource>> {
        let file = File::open(path)?;
        match self {
            Storage::Disk => Ok(Box::new(file)),
            Storage::Sim(disk) => Ok(Box::new(SimFile::new(file, file_id, Arc::clone(disk))?)),
        }
    }

    /// Opens a file for background work (a scan) without touching the deck files' cache state.
    pub fn open_background(&self, path: &Path, file_id: u64) -> io::Result<Box<dyn MediaSource>> {
        match self {
            Storage::Disk => Ok(Box::new(UncachedFile::open(path)?)),
            Storage::Sim(_) => self.open(path, file_id),
        }
    }

    /// Makes the next read of the file come from the disk, not from a cache.
    pub fn make_cold(&self, path: &Path, file_id: u64) -> io::Result<()> {
        match self {
            Storage::Disk => evict(path),
            Storage::Sim(disk) => {
                disk.forget(file_id);
                Ok(())
            }
        }
    }
}

pub fn file_id(path: &Path) -> u64 {
    let mut hasher = DefaultHasher::new();
    path.hash(&mut hasher);
    hasher.finish() >> 1
}

pub fn extension_of(path: &Path) -> Option<&str> {
    path.extension().and_then(|extension| extension.to_str())
}

/// Drops the file's pages from the page cache. Linux only; elsewhere the reads may stay warm.
pub fn evict(path: &Path) -> io::Result<()> {
    let file = File::open(path)?;
    drop_cached_range(&file, 0, 0)
}

#[cfg(target_os = "linux")]
fn drop_cached_range(file: &File, offset: u64, length: u64) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let status = unsafe {
        libc::posix_fadvise(
            file.as_raw_fd(),
            offset as libc::off_t,
            length as libc::off_t,
            libc::POSIX_FADV_DONTNEED,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status))
    }
}

#[cfg(not(target_os = "linux"))]
fn drop_cached_range(_file: &File, _offset: u64, _length: u64) -> io::Result<()> {
    Ok(())
}

struct SimFile {
    file: File,
    length: u64,
    position: u64,
    file_id: u64,
    disk: Arc<SimDisk>,
}

impl SimFile {
    fn new(file: File, file_id: u64, disk: Arc<SimDisk>) -> io::Result<SimFile> {
        let length = file.metadata()?.len();
        Ok(SimFile {
            file,
            length,
            position: 0,
            file_id,
            disk,
        })
    }
}

impl Read for SimFile {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.position < self.length && !buffer.is_empty() {
            self.disk.read(
                self.file_id,
                self.position,
                buffer.len() as u64,
                self.length,
            );
        }
        let read = self.file.read(buffer)?;
        self.position += read as u64;
        Ok(read)
    }
}

impl Seek for SimFile {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.position = self.file.seek(to)?;
        Ok(self.position)
    }
}

impl MediaSource for SimFile {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.length)
    }
}

const UNCACHED_BLOCK: usize = 256 * 1024;
const DIRECT_ALIGN: usize = 4096;

/// Reads that always reach the disk and leave the page cache alone: O_DIRECT where the file
/// system allows it, otherwise plain reads that drop each block from the cache afterwards.
struct UncachedFile {
    file: File,
    length: u64,
    position: u64,
    buffer: Vec<u8>,
    aligned_at: usize,
    block_start: u64,
    block_filled: usize,
    direct: bool,
}

impl UncachedFile {
    fn open(path: &Path) -> io::Result<UncachedFile> {
        let (file, direct) = match open_direct(path) {
            Ok(file) => (file, true),
            Err(_) => (File::open(path)?, false),
        };
        let length = file.metadata()?.len();
        let buffer = vec![0_u8; UNCACHED_BLOCK + DIRECT_ALIGN];
        let aligned_at = buffer.as_ptr().align_offset(DIRECT_ALIGN);
        Ok(UncachedFile {
            file,
            length,
            position: 0,
            buffer,
            aligned_at,
            block_start: u64::MAX,
            block_filled: 0,
            direct,
        })
    }

    fn fill(&mut self) -> io::Result<()> {
        let block_start = self.position / UNCACHED_BLOCK as u64 * UNCACHED_BLOCK as u64;
        let block = &mut self.buffer[self.aligned_at..self.aligned_at + UNCACHED_BLOCK];
        let filled = self.file.read_at(block, block_start)?;
        if !self.direct {
            drop_cached_range(&self.file, block_start, filled as u64)?;
        }
        self.block_start = block_start;
        self.block_filled = filled;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn open_direct(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECT)
        .open(path)
}

#[cfg(not(target_os = "linux"))]
fn open_direct(path: &Path) -> io::Result<File> {
    OpenOptions::new().read(true).open(path)
}

impl Read for UncachedFile {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.position >= self.length || buffer.is_empty() {
            return Ok(0);
        }
        let in_block = self.position >= self.block_start
            && self.position < self.block_start + self.block_filled as u64;
        if !in_block {
            self.fill()?;
            if self.position >= self.block_start + self.block_filled as u64 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
        let start = self.aligned_at + (self.position - self.block_start) as usize;
        let available = self.aligned_at + self.block_filled - start;
        let count = available.min(buffer.len());
        buffer[..count].copy_from_slice(&self.buffer[start..start + count]);
        self.position += count as u64;
        Ok(count)
    }
}

impl Seek for UncachedFile {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let target = match to {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::End(delta) => self.length.checked_add_signed(delta),
            SeekFrom::Current(delta) => self.position.checked_add_signed(delta),
        };
        self.position = target.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before the start of the file",
            )
        })?;
        Ok(self.position)
    }
}

impl MediaSource for UncachedFile {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.length)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/audio")
            .join(name)
    }

    #[test]
    fn uncached_reads_match_the_file() {
        let path = fixture("wav.wav");
        let expected = std::fs::read(&path).unwrap();
        let mut uncached = UncachedFile::open(&path).unwrap();
        let mut actual = Vec::new();
        let mut chunk = [0_u8; 7_000];
        loop {
            let read = uncached.read(&mut chunk).unwrap();
            if read == 0 {
                break;
            }
            actual.extend_from_slice(&chunk[..read]);
        }
        assert_eq!(actual, expected);

        uncached.seek(SeekFrom::End(-10)).unwrap();
        let mut tail = [0_u8; 10];
        uncached.read_exact(&mut tail).unwrap();
        assert_eq!(&tail[..], &expected[expected.len() - 10..]);
    }

    #[test]
    fn eviction_succeeds_on_a_regular_file() {
        evict(&fixture("flac.flac")).unwrap();
    }
}
