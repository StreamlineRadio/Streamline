//! Temporary: reports what `CancelSynchronousIo` does to calls that hang on a Windows runner.

use std::fs::File;
use std::io::{self, Read};
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::System::IO::CancelSynchronousIo;

use crate::test_files::{SilentPipe, WriteLease};

#[allow(unsafe_code)]
fn probe(what: &str, path: PathBuf, reads: bool) -> String {
    let (done, finished) = mpsc::channel();
    let started = Instant::now();
    let thread = thread::spawn(move || {
        let opened = File::open(&path);
        let opened_after = started.elapsed();
        let outcome = opened.and_then(|mut file| match reads {
            true => file.read(&mut [0; 16]).map(|read| format!("read {read}")),
            false => Ok("opened".to_owned()),
        });
        let _ = done.send((opened_after, outcome));
    });
    if let Ok(outcome) = finished.recv_timeout(Duration::from_secs(2)) {
        return format!("{what}: ended by itself with {outcome:?}");
    }
    let cancelled_at = Instant::now();
    // SAFETY: the join handle keeps the thread's handle open.
    let found = unsafe { CancelSynchronousIo(thread.as_raw_handle()) };
    let err = io::Error::last_os_error();
    let call_took = cancelled_at.elapsed();
    let outcome = finished.recv_timeout(Duration::from_secs(60));
    let ended_after = cancelled_at.elapsed();
    format!(
        "{what}: cancel returned {found} ({err}) in {call_took:?}, ended {ended_after:?} later with {outcome:?}"
    )
}

#[test]
fn report_what_a_cancel_does() {
    let directory = tempfile::tempdir().unwrap();
    let leased = directory.path().join("leased");
    std::fs::write(&leased, [0; 64]).unwrap();
    let on_a_share = |path: &str| {
        let path = path.trim_start_matches(r"\\?\");
        PathBuf::from(format!(r"\\localhost\{}$\{}", &path[..1], &path[3..]))
    };
    let mut report = Vec::new();

    let pipe = SilentPipe::new(directory.path());
    report.push(probe("local pipe read", pipe.path.clone(), true));

    let pipe = SilentPipe::new(directory.path());
    let through_smb = pipe
        .path
        .to_str()
        .unwrap()
        .replace(r"\\.\", r"\\localhost\");
    report.push(probe("smb pipe read", through_smb.into(), true));

    let lease = WriteLease::take(&leased);
    report.push(probe("local leased open", leased.clone(), false));
    drop(lease);

    let leased_on_a_share = on_a_share(leased.to_str().unwrap());
    report.push(probe(
        "smb open, no lease",
        leased_on_a_share.clone(),
        false,
    ));
    let lease = WriteLease::take(&leased);
    report.push(probe("smb leased open", leased_on_a_share, false));
    drop(lease);

    // An address for documentation (RFC 5737), which nothing answers at.
    let gone = PathBuf::from(r"\\192.0.2.1\share\song.wav");
    report.push(probe("open at a host that is gone", gone, false));

    panic!("\n{}", report.join("\n"));
}
