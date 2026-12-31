use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;

use symphonia::core::io::MediaSource;

use crate::ReadGate;

/// A file whose every read waits for the [`ReadGate`], so what reads it yields to decks.
pub(crate) struct GatedFile {
    file: File,
    read_gate: Arc<ReadGate>,
}

impl GatedFile {
    pub(crate) fn open(path: &Path, read_gate: &Arc<ReadGate>) -> io::Result<Self> {
        Ok(Self {
            file: File::open(path)?,
            read_gate: Arc::clone(read_gate),
        })
    }
}

impl Read for GatedFile {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.read_gate.read(|| self.file.read(buffer))
    }
}

impl Seek for GatedFile {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.file.seek(to)
    }
}

impl MediaSource for GatedFile {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        self.file.metadata().ok().map(|metadata| metadata.len())
    }
}
