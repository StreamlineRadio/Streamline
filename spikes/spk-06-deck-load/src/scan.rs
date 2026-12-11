//! Background load that competes with deck loads: tag reads (head and tail of each file) and an
//! analysis pass that decodes whole files. Threads run at nice 10, like the background pool.

use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::io::MediaSource;

use crate::deck;
use crate::media::{Storage, extension_of};

const TAG_HEAD_BYTES: usize = 64 * 1024;
const TAG_TAIL_BYTES: usize = 32 * 1024;
pub const TAG_READERS: usize = 2;
/// Scan file ids live above this, apart from the deck files' ids.
const SCAN_ID_BASE: u64 = 1 << 63;

/// With `Yield`, background reads don't start while any deck loads or seeks. `OneAtATime` also
/// runs one background read at a time, always: the rule the bench started with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanPolicy {
    Unthrottled,
    Yield,
    OneAtATime,
}

#[derive(Default)]
pub struct IoGate {
    foreground: AtomicUsize,
    background: Mutex<()>,
}

pub struct ForegroundGuard<'a> {
    gate: &'a IoGate,
}

impl Drop for ForegroundGuard<'_> {
    fn drop(&mut self) {
        self.gate.foreground.fetch_sub(1, Ordering::SeqCst);
    }
}

impl IoGate {
    /// Held by a deck while it loads or seeks.
    pub fn foreground(&self) -> ForegroundGuard<'_> {
        self.foreground.fetch_add(1, Ordering::SeqCst);
        ForegroundGuard { gate: self }
    }

    fn wait_for_decks(&self) {
        while self.foreground.load(Ordering::SeqCst) > 0 {
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn background_turn(&self) -> MutexGuard<'_, ()> {
        loop {
            self.wait_for_decks();
            let turn = self.background.lock().unwrap();
            if self.foreground.load(Ordering::SeqCst) == 0 {
                return turn;
            }
        }
    }
}

struct GatedSource {
    inner: Box<dyn MediaSource>,
    gate: Arc<IoGate>,
    one_at_a_time: bool,
}

impl Read for GatedSource {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let _turn = if self.one_at_a_time {
            Some(self.gate.background_turn())
        } else {
            self.gate.wait_for_decks();
            None
        };
        self.inner.read(buffer)
    }
}

impl Seek for GatedSource {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.inner.seek(to)
    }
}

impl MediaSource for GatedSource {
    fn is_seekable(&self) -> bool {
        self.inner.is_seekable()
    }

    fn byte_len(&self) -> Option<u64> {
        self.inner.byte_len()
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ScanStats {
    pub files_tagged: u64,
    pub files_analyzed: u64,
}

pub struct ScanLoad {
    stop: Arc<AtomicBool>,
    tagged: Arc<AtomicU64>,
    analyzed: Arc<AtomicU64>,
    threads: Vec<JoinHandle<()>>,
}

pub fn analysis_threads() -> usize {
    thread::available_parallelism().map_or(1, |count| (count.get() / 4).max(1))
}

pub struct ScanContext {
    pub storage: Arc<Storage>,
    pub codecs: Arc<CodecRegistry>,
    pub gate: Arc<IoGate>,
    pub policy: ScanPolicy,
    pub tag_readers: usize,
}

impl ScanContext {
    fn open(&self, path: &std::path::Path, file_id: u64) -> io::Result<Box<dyn MediaSource>> {
        let inner = self.storage.open_background(path, file_id)?;
        Ok(match self.policy {
            ScanPolicy::Unthrottled => inner,
            ScanPolicy::Yield | ScanPolicy::OneAtATime => Box::new(GatedSource {
                inner,
                gate: Arc::clone(&self.gate),
                one_at_a_time: self.policy == ScanPolicy::OneAtATime,
            }),
        })
    }
}

impl ScanLoad {
    pub fn start(files: Vec<PathBuf>, context: ScanContext) -> ScanLoad {
        let stop = Arc::new(AtomicBool::new(false));
        let tagged = Arc::new(AtomicU64::new(0));
        let analyzed = Arc::new(AtomicU64::new(0));
        let next_id = Arc::new(AtomicU64::new(SCAN_ID_BASE));
        let files = Arc::new(files);
        let context = Arc::new(context);
        let mut threads = Vec::new();

        for worker in 0..context.tag_readers + analysis_threads() {
            let is_tag_reader = worker < context.tag_readers;
            let stop = Arc::clone(&stop);
            let counter = Arc::clone(if is_tag_reader { &tagged } else { &analyzed });
            let next_id = Arc::clone(&next_id);
            let files = Arc::clone(&files);
            let context = Arc::clone(&context);
            threads.push(thread::spawn(move || {
                lower_priority();
                let mut index = worker;
                while !stop.load(Ordering::SeqCst) {
                    let path = &files[index % files.len()];
                    index += 1;
                    let file_id = next_id.fetch_add(1, Ordering::SeqCst);
                    let Ok(media) = context.open(path, file_id) else {
                        continue;
                    };
                    let done = if is_tag_reader {
                        read_tags(media).is_ok()
                    } else {
                        deck::decode_to_end(media, extension_of(path), &context.codecs).is_ok()
                    };
                    if let Storage::Sim(disk) = context.storage.as_ref() {
                        disk.forget(file_id);
                    }
                    if done {
                        counter.fetch_add(1, Ordering::SeqCst);
                    }
                }
            }));
        }

        ScanLoad {
            stop,
            tagged,
            analyzed,
            threads,
        }
    }

    pub fn stop(self) -> ScanStats {
        self.stop.store(true, Ordering::SeqCst);
        for handle in self.threads {
            handle.join().unwrap();
        }
        ScanStats {
            files_tagged: self.tagged.load(Ordering::SeqCst),
            files_analyzed: self.analyzed.load(Ordering::SeqCst),
        }
    }
}

fn read_tags(mut media: Box<dyn MediaSource>) -> io::Result<()> {
    let mut head = vec![0_u8; TAG_HEAD_BYTES];
    read_up_to(&mut media, &mut head)?;
    let length = media.byte_len().unwrap_or(0);
    let tail_start = length.saturating_sub(TAG_TAIL_BYTES as u64);
    media.seek(SeekFrom::Start(tail_start))?;
    let mut tail = vec![0_u8; TAG_TAIL_BYTES];
    read_up_to(&mut media, &mut tail)?;
    Ok(())
}

fn read_up_to(media: &mut Box<dyn MediaSource>, buffer: &mut [u8]) -> io::Result<()> {
    let mut filled = 0;
    while filled < buffer.len() {
        let read = media.read(&mut buffer[filled..])?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn lower_priority() {
    // On Linux, PRIO_PROCESS with id 0 sets the nice value of the calling thread only.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 10);
    }
}

#[cfg(not(target_os = "linux"))]
fn lower_priority() {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn yielding_reads_overlap_while_no_deck_is_active() {
        let gate = Arc::new(IoGate::default());
        let _first_read = gate.background_turn();
        let second_read = {
            let gate = Arc::clone(&gate);
            thread::spawn(move || gate.wait_for_decks())
        };
        second_read.join().unwrap();
    }

    #[test]
    fn background_waits_while_a_deck_is_in_the_foreground() {
        let gate = Arc::new(IoGate::default());
        let guard = gate.foreground();
        let waiter = {
            let gate = Arc::clone(&gate);
            thread::spawn(move || {
                let started = Instant::now();
                let _turn = gate.background_turn();
                started.elapsed()
            })
        };
        thread::sleep(Duration::from_millis(50));
        drop(guard);
        assert!(waiter.join().unwrap() >= Duration::from_millis(45));
    }
}
