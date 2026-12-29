//! A file as a stream, which is how the standard library of a module reads and writes one. The ones of
//! the library use threads that nobody counts, and close the file on the thread of all modules. So these
//! have every part of a file read and written in a file call, by a stream of the library.

use std::sync::Arc;

use bytes::Bytes;
use wasmtime::component::Resource;
use wasmtime_wasi::async_trait;
use wasmtime_wasi::filesystem::Descriptor;
use wasmtime_wasi::p2::bindings::filesystem::types::HostDescriptor;
use wasmtime_wasi::p2::{
    DynInputStream, DynOutputStream, FsResult, InputStream, OutputStream, Pollable, StreamError,
    StreamResult,
};
use wasmtime_wasi::runtime::{AbortOnDropJoinHandle, spawn};

use crate::files::{Library, OpenFile};

/// The most that goes in one part.
const PART: usize = 64 << 10;

/// What is read when the module doesn't say how much it wants.
const ANY_PART: usize = 4 << 10;

/// A part that a call works on. Dropping it ends the wait for the call, and not the call.
type Work<T> = AbortOnDropJoinHandle<StreamResult<T>>;

pub(crate) struct Reader {
    file: Arc<OpenFile>,
    offset: u64,
    state: Reading,
}

enum Reading {
    Idle,
    Busy(Work<Bytes>),
    Done(Bytes),
    Failed(StreamError),
    Closed,
}

impl Reader {
    /// Fails for what can't be read.
    pub(crate) fn new(file: Arc<OpenFile>, offset: u64) -> FsResult<Self> {
        reader(&mut Library::new(), &file, offset)?;
        Ok(Reader {
            file,
            offset,
            state: Reading::Idle,
        })
    }

    fn start(&mut self, size: usize) {
        let (file, offset) = (Arc::clone(&self.file), self.offset);
        self.state = Reading::Busy(spawn(async move {
            let calls = Arc::clone(file.calls());
            let read = move || {
                let library = &mut Library::new();
                let reader = reader(library, &file, offset).map_err(trap)?;
                Library::wait_for(library.table.get_mut(&reader)?.blocking_read(size))
            };
            calls.run(read).await
        }));
    }
}

fn reader(
    library: &mut Library,
    file: &OpenFile,
    offset: u64,
) -> FsResult<Resource<DynInputStream>> {
    let file = library.add(file)?;
    library.view().read_via_stream(file, offset)
}

#[async_trait]
impl Pollable for Reader {
    async fn ready(&mut self) {
        if let Reading::Idle = self.state {
            self.start(ANY_PART);
        }
        if let Reading::Busy(work) = &mut self.state {
            self.state = match work.await {
                Ok(bytes) => Reading::Done(bytes),
                Err(err) => Reading::Failed(err),
            };
        }
    }
}

#[async_trait]
impl InputStream for Reader {
    fn read(&mut self, size: usize) -> StreamResult<Bytes> {
        match std::mem::replace(&mut self.state, Reading::Closed) {
            Reading::Idle => {
                self.state = Reading::Idle;
                if size > 0 {
                    self.start(size.min(PART));
                }
                Ok(Bytes::new())
            }
            Reading::Done(mut bytes) => {
                let read = bytes.split_to(size.min(bytes.len()));
                self.offset += read.len() as u64;
                self.state = if bytes.is_empty() {
                    Reading::Idle
                } else {
                    Reading::Done(bytes)
                };
                Ok(read)
            }
            busy @ Reading::Busy(_) => {
                self.state = busy;
                Ok(Bytes::new())
            }
            Reading::Failed(err) => Err(err),
            Reading::Closed => Err(StreamError::Closed),
        }
    }

    /// Asks the disk for as much as the module wants, and not for any part.
    async fn blocking_read(&mut self, size: usize) -> StreamResult<Bytes> {
        let read = self.read(size)?;
        if size == 0 || !read.is_empty() {
            return Ok(read);
        }
        self.ready().await;
        self.read(size)
    }
}

pub(crate) struct Writer {
    file: Arc<OpenFile>,
    to: To,
    state: Writing,
}

#[derive(Clone, Copy)]
pub(crate) enum To {
    Offset(u64),
    End,
}

enum Writing {
    Idle,
    Busy { work: Work<()>, length: usize },
    Failed(StreamError),
    Closed,
}

impl Writer {
    /// Fails for what can't be written.
    pub(crate) fn new(file: Arc<OpenFile>, to: To) -> FsResult<Self> {
        writer(&mut Library::new(), &file, to)?;
        Ok(Writer {
            file,
            to,
            state: Writing::Idle,
        })
    }
}

fn writer(library: &mut Library, file: &OpenFile, to: To) -> FsResult<Resource<DynOutputStream>> {
    let file: Resource<Descriptor> = library.add(file)?;
    match to {
        To::Offset(offset) => library.view().write_via_stream(file, offset),
        To::End => library.view().append_via_stream(file),
    }
}

#[async_trait]
impl Pollable for Writer {
    async fn ready(&mut self) {
        if let Writing::Busy { work, length } = &mut self.state {
            let done = work.await;
            if let To::Offset(offset) = &mut self.to {
                *offset += *length as u64;
            }
            self.state = done.map_or_else(Writing::Failed, |()| Writing::Idle);
        }
    }
}

#[async_trait]
impl OutputStream for Writer {
    fn check_write(&mut self) -> StreamResult<usize> {
        match self.state {
            Writing::Idle => Ok(PART),
            Writing::Busy { .. } => Ok(0),
            _ => self.flush().map(|()| 0),
        }
    }

    fn write(&mut self, bytes: Bytes) -> StreamResult<()> {
        match self.state {
            Writing::Idle if bytes.len() <= PART => {}
            Writing::Closed => return Err(StreamError::Closed),
            _ => return Err(StreamError::trap("the module writes more than it may")),
        }
        let (file, to, length) = (Arc::clone(&self.file), self.to, bytes.len());
        let work = spawn(async move {
            let calls = Arc::clone(file.calls());
            let write = move || {
                let library = &mut Library::new();
                let writer = writer(library, &file, to).map_err(trap)?;
                let writer = library.table.get_mut(&writer)?;
                Library::wait_for(writer.blocking_write_and_flush(bytes))
            };
            calls.run(write).await
        });
        self.state = Writing::Busy { work, length };
        Ok(())
    }

    /// What was written is with the system already, or on its way there.
    fn flush(&mut self) -> StreamResult<()> {
        if let Writing::Idle | Writing::Busy { .. } = self.state {
            return Ok(());
        }
        match std::mem::replace(&mut self.state, Writing::Closed) {
            Writing::Failed(err) => Err(err),
            _ => Err(StreamError::Closed),
        }
    }

    /// The module is done with it, and what it wrote last still goes to the file.
    async fn cancel(&mut self) {
        self.ready().await;
    }
}

fn trap(err: impl Into<wasmtime::Error>) -> StreamError {
    StreamError::Trap(err.into())
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::io::ErrorKind;
    use std::path::Path;

    use tempfile::tempdir;
    use tokio::runtime::Handle;
    use wasmtime_wasi::{FsPerms, OpenMode};

    use super::*;
    use crate::file_calls::FileCalls;

    fn open(path: &Path, writes: bool) -> Arc<OpenFile> {
        let file = File::options().read(true).write(writes).open(path).unwrap();
        let mode = OpenMode::READ | OpenMode::WRITE;
        let file = wasmtime_wasi::filesystem::File::new(file, FsPerms::ReadWrite, mode, true);
        let calls = FileCalls::new(Handle::current()).of(&"com.alice.jingles".parse().unwrap());
        let file = OpenFile::new(Descriptor::File(file), path.to_owned(), None, calls);
        Arc::new(file)
    }

    #[tokio::test]
    async fn a_module_can_ask_for_a_part_and_wait_for_it_later() {
        let folder = tempdir().unwrap();
        let path = folder.path().join("a.txt");
        fs::write(&path, "hello").unwrap();
        let mut reader = Reader::new(open(&path, false), 1).unwrap();

        assert!(reader.read(3).unwrap().is_empty());
        assert!(reader.read(3).unwrap().is_empty());
        reader.ready().await;
        assert_eq!(reader.read(2).unwrap(), "el");
        assert_eq!(reader.blocking_read(9).await.unwrap(), "l");
        // It waits for any part, when it didn't ask for one.
        reader.ready().await;
        assert_eq!(reader.read(9).unwrap(), "o");

        let at_the_end = reader.blocking_read(9).await;
        assert!(matches!(at_the_end, Err(StreamError::Closed)));
        assert!(matches!(reader.read(9), Err(StreamError::Closed)));
    }

    #[tokio::test]
    async fn a_module_can_write_a_part_and_wait_for_it_later() {
        let folder = tempdir().unwrap();
        let path = folder.path().join("a.txt");
        for (to, expected) in [(To::Offset(1), "habco"), (To::End, "helloabc")] {
            fs::write(&path, "hello").unwrap();
            let mut writer = Writer::new(open(&path, true), to).unwrap();

            writer.write("a".into()).unwrap();
            assert_eq!(writer.check_write().unwrap(), 0);
            writer.flush().unwrap();
            writer.ready().await;
            assert_eq!(writer.check_write().unwrap(), PART);
            writer.write("bc".into()).unwrap();
            // The end of the stream waits for what is on its way.
            writer.cancel().await;

            assert_eq!(fs::read_to_string(&path).unwrap(), expected);
        }
    }

    #[tokio::test]
    async fn a_part_that_cant_be_written_is_an_error_once_and_ends_the_stream() {
        let folder = tempdir().unwrap();
        let path = folder.path().join("a.txt");
        fs::write(&path, "hello").unwrap();
        let mut writer = Writer::new(open(&path, false), To::Offset(0)).unwrap();

        let written = writer.blocking_write_and_flush("a".into()).await;

        let Err(StreamError::LastOperationFailed(err)) = written else {
            panic!("{written:?}");
        };
        let err = err.downcast_ref::<std::io::Error>().unwrap();
        assert_ne!(err.kind(), ErrorKind::Other);
        assert!(matches!(writer.check_write(), Err(StreamError::Closed)));
        assert!(matches!(writer.write("a".into()), Err(StreamError::Closed)));
    }
}
