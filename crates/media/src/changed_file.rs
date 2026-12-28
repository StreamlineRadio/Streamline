//! A file that a reader sees with some of its bytes changed, to keep the reader from a part of it.
//! The file itself stays as it is, and so do the positions in it.

use std::io::{self, BufReader, Read, Seek, SeekFrom};

use symphonia::core::io::MediaSource;

/// A byte of a file, by its position, and what it is read as.
pub(crate) type Change = (u64, u8);

pub(crate) struct ChangedFile<File> {
    file: File,
    /// In the order of the positions.
    changes: Vec<Change>,
    position: u64,
}

impl<File: Seek> ChangedFile<File> {
    /// `file` with `changes`, from its start.
    pub(crate) fn new(mut file: File, mut changes: Vec<Change>) -> io::Result<Self> {
        file.seek(SeekFrom::Start(0))?;
        changes.sort_unstable();
        Ok(Self {
            file,
            changes,
            position: 0,
        })
    }
}

impl<File: Read> Read for ChangedFile<File> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.file.read(buffer)?;
        let end = self.position + read as u64;
        let first = self.changes.partition_point(|(at, _)| *at < self.position);
        for (at, byte) in self.changes[first..].iter().take_while(|(at, _)| *at < end) {
            buffer[(at - self.position) as usize] = *byte;
        }
        self.position = end;
        Ok(read)
    }
}

impl<File: Seek> Seek for ChangedFile<File> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.position = self.file.seek(to)?;
        Ok(self.position)
    }
}

impl<File: MediaSource> MediaSource for ChangedFile<File> {
    fn is_seekable(&self) -> bool {
        self.file.is_seekable()
    }

    fn byte_len(&self) -> Option<u64> {
        self.file.byte_len()
    }
}

/// The bytes at a position, for finding out what to change.
pub(crate) fn read_at<const LENGTH: usize>(
    file: &mut (impl Read + Seek + ?Sized),
    at: u64,
) -> io::Result<[u8; LENGTH]> {
    let mut bytes = [0; LENGTH];
    file.seek(SeekFrom::Start(at))?;
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// Reads the headers of a file one after the other, for finding out what to change. The steps
/// between them can be small, so it reads ahead.
pub(crate) struct Headers<File> {
    file: BufReader<File>,
    position: u64,
}

impl<File: Read + Seek> Headers<File> {
    pub(crate) fn new(mut file: File) -> io::Result<Self> {
        file.seek(SeekFrom::Start(0))?;
        Ok(Self {
            file: BufReader::new(file),
            position: 0,
        })
    }

    pub(crate) fn read_at<const LENGTH: usize>(&mut self, at: u64) -> io::Result<[u8; LENGTH]> {
        let mut bytes = [0; LENGTH];
        self.fill_at(at, &mut bytes)?;
        Ok(bytes)
    }

    pub(crate) fn fill_at(&mut self, at: u64, bytes: &mut [u8]) -> io::Result<()> {
        self.file.seek_relative(at as i64 - self.position as i64)?;
        self.position = at;
        self.file.read_exact(bytes)?;
        self.position += bytes.len() as u64;
        Ok(())
    }
}
