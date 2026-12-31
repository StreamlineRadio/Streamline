//! The FFmpeg that encodes AAC, for tests.
//!
//! [`Fake`] is a small program that does what a test asks, like crash or hang. It runs everywhere.
//! [`real`] is the one that `tools/ffmpeg/build.sh` makes. When it isn't built it is `None` and the
//! test returns early. With `STREAMLINE_FFMPEG=required`, which CI sets, it panics instead, so a test
//! can't pass by skipping.

use std::env;
use std::env::consts::EXE_SUFFIX;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;

/// The FFmpeg that Streamline ships at `path`, or `None` when it isn't there.
///
/// ```no_run
/// # let path = std::path::Path::new("");
/// let Some(program) = streamline_test_ffmpeg::real(path) else {
///     return;
/// };
/// ```
pub fn real(path: &Path) -> Option<&Path> {
    let is_required = env::var("STREAMLINE_FFMPEG").is_ok_and(|value| value == "required");
    if path.is_file() {
        return Some(path);
    }
    let message = format!(
        "there is no FFmpeg at {}; make it with tools/ffmpeg/build.sh",
        path.display()
    );
    assert!(!is_required, "{message} (STREAMLINE_FFMPEG=required)");
    eprintln!("skipping: {message}");
    None
}

/// A fake FFmpeg in a folder of its own. It writes frames without sound: after the header of ADTS
/// come the number of the frame and the peak of its audio, see [`Frame`].
pub struct Fake {
    folder: TempDir,
}

/// What a [`Fake`] was started with.
#[derive(Debug)]
pub struct Start {
    pub process_id: u32,
    pub working_folder: PathBuf,
    /// Besides its three pipes. Only known on Linux.
    pub open_files: Vec<String>,
    /// The names of its environment variables.
    pub environment: Vec<String>,
    pub arguments: String,
}

impl Fake {
    /// Does what the first line says the first time that it starts, and so on. The last line counts
    /// for all the times after that too.
    ///
    /// - `encode`: a frame for every 1,024 samples and one in front, until stdin closes.
    /// - `encode-slowly`: the same, with 2 ms for each frame. The real one needs less than 1.
    /// - `crash-after <frames>`: encodes, then writes half a frame and some words, and fails.
    /// - `hang-after <frames>`: encodes, then does nothing any more.
    /// - `ends-after <frames>`: encodes, then ends as if all is well.
    /// - `never-ends`: encodes, but goes on when stdin closes.
    /// - `chatty`: writes a megabyte to stderr first.
    /// - `garbage`: writes something that isn't AAC.
    /// - `floods`: writes frames that nobody asked for.
    pub fn new(script: &[&str]) -> Self {
        let program = Path::new(env!("FAKE_FFMPEG"));
        // Next to it, because a link can't go to another disk. A copy can't start while another test
        // starts a process: Linux says that somebody still writes to it.
        let folder = TempDir::new_in(program.parent().unwrap()).unwrap();
        fs::write(folder.path().join("script"), script.join("\n")).unwrap();
        let fake = Self { folder };
        fs::hard_link(program, fake.path()).unwrap();
        fake
    }

    pub fn path(&self) -> PathBuf {
        self.folder
            .path()
            .join(format!("streamline-ffmpeg{EXE_SUFFIX}"))
    }

    /// Every time that it started, in order.
    pub fn starts(&self) -> Vec<Start> {
        (0..)
            .map_while(|start| {
                fs::read_to_string(self.folder.path().join(format!("start-{start}"))).ok()
            })
            .map(|text| {
                let lines: Vec<&str> = text.lines().collect();
                let words =
                    |line: usize| lines[line].split_whitespace().map(str::to_owned).collect();
                Start {
                    process_id: lines[0].parse().unwrap(),
                    working_folder: lines[1].into(),
                    open_files: words(2),
                    environment: words(3),
                    arguments: lines[4].to_owned(),
                }
            })
            .collect()
    }
}

impl Start {
    pub fn is_running(&self) -> bool {
        let process_id = self.process_id.to_string();
        let mut list = if cfg!(windows) {
            let mut list = Command::new("tasklist");
            list.args(["/NH", "/FO", "CSV", "/FI"]);
            list.arg(format!("PID eq {process_id}"));
            list
        } else {
            let mut list = Command::new("ps");
            list.args(["-o", "pid=,stat=", "-p", &process_id]);
            list
        };
        let list = list.output().unwrap();
        let text = String::from_utf8_lossy(&list.stdout);
        if cfg!(windows) {
            text.contains(&format!("\"{process_id}\""))
        } else {
            // One that ended stays in the list until its parent asks how.
            !text.trim().is_empty() && !text.contains('Z')
        }
    }
}

/// A frame from a [`Fake`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    /// Starts at 0 with every start of the program.
    pub number: u32,
    pub peak: f32,
}

/// The frames in `bytes`. Panics when it holds anything but whole frames.
pub fn fake_frames(bytes: &[u8]) -> Vec<Frame> {
    let (frames, rest) = split_frames(bytes);
    assert!(rest.is_empty(), "the last frame is cut off");
    frames
        .into_iter()
        .map(|frame| Frame {
            number: u32::from_le_bytes(frame[7..11].try_into().unwrap()),
            peak: f32::from_le_bytes(frame[11..15].try_into().unwrap()),
        })
        .collect()
}

/// The whole frames of ADTS in `bytes`, and what is left when the last one is cut off. Panics when
/// it doesn't start with a frame or has anything else in between.
pub fn split_frames(mut bytes: &[u8]) -> (Vec<&[u8]>, &[u8]) {
    let mut frames = Vec::new();
    while bytes.len() >= 7 {
        assert_eq!(bytes[..2], [0xFF, 0xF1], "after {} frames", frames.len());
        let length = usize::from(bytes[3] & 0b11) << 11
            | usize::from(bytes[4]) << 3
            | usize::from(bytes[5] >> 5);
        let Some((frame, rest)) = bytes.split_at_checked(length) else {
            break;
        };
        frames.push(frame);
        bytes = rest;
    }
    (frames, bytes)
}
