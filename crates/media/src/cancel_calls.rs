//! Cancels the file calls of a thread on Windows, which is the only way to end an open or a read
//! that hangs there. The one place of the crate that calls Windows itself, with unsafe code.

use std::os::windows::io::AsRawHandle;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows_sys::Win32::System::IO::CancelSynchronousIo;

const CANCEL_THREAD: &str = "deck-cancel";
const FIRST_WAIT: Duration = Duration::from_millis(1);
const LONGEST_WAIT: Duration = Duration::from_secs(1);

/// Cancels the calls of `thread` until it ends. `thread` must do nothing else after the work that is
/// cancelled. A call that its driver can't cancel goes on until the file answers.
///
/// Every `thread` gets a thread of its own that cancels, because a cancel can hang as well: one of
/// an open on an SMB share that waited for a lease took 4 minutes, until the open itself gave up.
pub(crate) fn cancel_until_it_ends(thread: JoinHandle<()>) {
    // Without this thread, the call goes on like one that can't be cancelled.
    let _ = thread::Builder::new()
        .name(CANCEL_THREAD.into())
        .spawn(move || keep_cancelling(&thread));
}

/// One cancel is not enough: it only ends the call the thread is in at that moment, and does
/// nothing for a thread that is just about to make one.
fn keep_cancelling(thread: &JoinHandle<()>) {
    let mut wait = FIRST_WAIT;
    while !thread.is_finished() {
        cancel_call(thread);
        thread::sleep(wait);
        wait = (2 * wait).min(LONGEST_WAIT);
    }
}

#[allow(unsafe_code)]
fn cancel_call(thread: &JoinHandle<()>) {
    // SAFETY: the join handle keeps the handle of its thread open, also once the thread has ended,
    // so this can't reach another thread. It has every right to its thread, which `CreateThread`
    // gives it. The call takes no pointers.
    unsafe { CancelSynchronousIo(thread.as_raw_handle()) };
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::{self, PipeWriter, Read};
    use std::os::windows::io::OwnedHandle;
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError};

    use windows_sys::Win32::Foundation::ERROR_OPERATION_ABORTED;

    use super::*;
    use crate::test_files::{wait_until, within_limit};

    const WAIT: Duration = Duration::from_secs(5);

    /// A thread that makes `reads` reads of a pipe that stays silent, and tells how each ended.
    /// The first read starts after `idle`.
    fn hang_in_reads(
        reads: usize,
        idle: Duration,
    ) -> (JoinHandle<()>, Receiver<Option<i32>>, PipeWriter) {
        let (reader, writer) = io::pipe().unwrap();
        let (ended, reads_ended) = mpsc::channel();
        let thread = thread::spawn(move || {
            thread::sleep(idle);
            let mut file = File::from(OwnedHandle::from(reader));
            for _ in 0..reads {
                let read = file.read(&mut [0]);
                let _ = ended.send(read.err().and_then(|err| err.raw_os_error()));
            }
        });
        (thread, reads_ended, writer)
    }

    const ABORTED: Option<i32> = Some(ERROR_OPERATION_ABORTED as i32);

    #[test]
    fn a_read_that_starts_after_the_first_cancel_is_cancelled_too() {
        let (thread, reads_ended, _writer) = hang_in_reads(1, Duration::from_millis(200));

        cancel_until_it_ends(thread);

        assert_eq!(reads_ended.recv_timeout(WAIT), Ok(ABORTED));
    }

    #[test]
    fn every_read_until_the_thread_ends_is_cancelled() {
        let (thread, reads_ended, _writer) = hang_in_reads(3, Duration::ZERO);

        cancel_until_it_ends(thread);

        for read in 1..=3 {
            assert_eq!(reads_ended.recv_timeout(WAIT), Ok(ABORTED), "read {read}");
        }
    }

    #[test]
    fn cancelling_a_thread_that_has_ended_ends_at_once() {
        let thread = thread::spawn(|| {});
        wait_until(|| thread.is_finished(), "the thread did not end");

        within_limit("cancelling goes on after the end", move || {
            cancel_call(&thread);
            keep_cancelling(&thread);
        });
    }

    #[test]
    fn a_cancel_leaves_the_reads_of_other_threads_alone() {
        let (cancelled, cancelled_ended, _writer) = hang_in_reads(1, Duration::ZERO);
        let (_other, other_ended, _other_writer) = hang_in_reads(1, Duration::ZERO);

        cancel_until_it_ends(cancelled);

        assert_eq!(cancelled_ended.recv_timeout(WAIT), Ok(ABORTED));
        assert_eq!(
            other_ended.recv_timeout(Duration::from_millis(200)),
            Err(RecvTimeoutError::Timeout)
        );
    }
}
