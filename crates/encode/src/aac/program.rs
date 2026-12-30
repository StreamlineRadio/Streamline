//! The FFmpeg that encodes AAC: where it is, and how it starts.

use std::env;
use std::env::consts::EXE_SUFFIX;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::process::{Child, Command};

use crate::convert::PcmFormat;

#[cfg_attr(windows, path = "program/windows.rs")]
#[cfg_attr(unix, path = "program/unix.rs")]
mod system;

const NAME: &str = "streamline-ffmpeg";

#[cfg(debug_assertions)]
const HOW_TO_GET_IT: &str = ". Make it with tools/ffmpeg/build.sh, see tools/ffmpeg/README.md";
#[cfg(not(debug_assertions))]
const HOW_TO_GET_IT: &str = "";

/// What is wrong with the program that encodes AAC.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AacError {
    #[error("the FFmpeg that encodes AAC is not at {path}{HOW_TO_GET_IT}", path = .0.display())]
    Missing(PathBuf),
    /// It may not run, or a virus scanner stopped it.
    #[error("the system doesn't let the FFmpeg that encodes AAC start: {0}")]
    Blocked(String),
    /// It crashed, didn't start or wrote something else than AAC.
    #[error("the FFmpeg that encodes AAC stopped: {0}")]
    Ended(String),
    #[error("the FFmpeg that encodes AAC hangs")]
    Hung,
}

/// Where the FFmpeg that encodes AAC is.
#[derive(Debug, Clone)]
pub struct AacProgram(PathBuf);

impl AacProgram {
    /// The one that comes with Streamline. It is next to the app, where Tauri puts
    /// `streamline-ffmpeg-<target>` without the target in its name. It is never one of the system or
    /// the PATH.
    ///
    /// A debug build that has none next to it takes the one that `tools/ffmpeg/build.sh` made, in
    /// the `target/ffmpeg` of the repo.
    pub fn bundled() -> Self {
        let app = env::current_exe().unwrap_or_default();
        let program = Self(app.with_file_name(format!("{NAME}{EXE_SUFFIX}")));
        #[cfg(debug_assertions)]
        if !program.0.is_file() {
            return Self::in_the_repo();
        }
        program
    }

    #[cfg(debug_assertions)]
    fn in_the_repo() -> Self {
        let system = if cfg!(windows) {
            "pc-windows-msvc"
        } else if cfg!(target_os = "macos") {
            "apple-darwin"
        } else {
            "unknown-linux-gnu"
        };
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ffmpeg");
        Self(folder.join(format!("{NAME}-{}-{system}{EXE_SUFFIX}", env::consts::ARCH)))
    }

    /// Another one, by its whole path.
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Starts it on this thread, which has to be in a tokio runtime and has to live as long as the
    /// program: on Linux the end of the thread ends the program.
    pub(super) fn start(
        &self,
        bitrate_kbps: u32,
        format: PcmFormat,
    ) -> Result<(Child, system::Leash), AacError> {
        // The system would look for a name without a folder in the PATH.
        if !self.0.is_absolute() || !self.0.is_file() {
            return Err(AacError::Missing(self.0.clone()));
        }
        let mut command = Command::new(&self.0);
        command
            .args(arguments(bitrate_kbps, format))
            // With `FFREPORT` it would write a file.
            .env_clear()
            // The folder of the app itself can be gone, or on a USB stick that has to come out.
            .current_dir(self.0.parent().unwrap_or(Path::new("/")))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        system::prepare(&mut command);
        let process = command.spawn().map_err(|err| self.start_error(&err))?;
        let leash = system::Leash::of(&process).map_err(|err| AacError::Ended(err.to_string()))?;
        Ok((process, leash))
    }

    fn start_error(&self, err: &io::Error) -> AacError {
        match err.kind() {
            ErrorKind::NotFound => AacError::Missing(self.0.clone()),
            ErrorKind::PermissionDenied => AacError::Blocked(err.to_string()),
            _ if system::is_refused(err) => AacError::Blocked(err.to_string()),
            _ => AacError::Ended(err.to_string()),
        }
    }
}

/// What every option is for is in `tools/ffmpeg/README.md`.
fn arguments(bitrate_kbps: u32, format: PcmFormat) -> Vec<String> {
    let PcmFormat {
        sample_rate,
        channels,
    } = format;
    format!(
        "-hide_banner -nostdin -loglevel error -probesize 32 \
         -f f32le -ar {sample_rate} -ac {channels} -i pipe:0 \
         -c:a aac -b:a {bitrate_kbps}k -f adts pipe:1"
    )
    .split(' ')
    .map(str::to_owned)
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORMAT: PcmFormat = PcmFormat {
        sample_rate: 44_100,
        channels: 2,
    };

    #[cfg(debug_assertions)]
    #[test]
    fn a_debug_build_takes_the_program_that_is_built_in_the_repo() {
        let path = AacProgram::bundled().0;
        let name = path.file_name().unwrap().to_str().unwrap();

        assert!(path.is_absolute(), "{path:?}");
        // The tests have none next to them.
        let folder = path.parent().unwrap();
        assert!(folder.ends_with("target/ffmpeg"), "{path:?}");
        assert!(
            name.starts_with("streamline-ffmpeg-") && name.ends_with(EXE_SUFFIX),
            "{path:?}"
        );
    }

    /// The system would take one from the PATH.
    #[test]
    fn a_name_without_a_folder_is_never_started() {
        for name in ["sh", "cmd.exe", "ffmpeg", ""] {
            let error = AacProgram::at(name).start(128, FORMAT).err();
            assert_eq!(error, Some(AacError::Missing(name.into())));
        }
    }

    #[test]
    fn a_missing_program_says_how_to_get_it() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("streamline-ffmpeg");

        let error = AacProgram::at(&path).start(128, FORMAT).err().unwrap();

        assert_eq!(error, AacError::Missing(path.clone()));
        let text = error.to_string();
        assert!(text.contains(path.to_str().unwrap()), "{text}");
        assert_eq!(
            text.contains("tools/ffmpeg/build.sh"),
            cfg!(debug_assertions)
        );
    }

    #[test]
    fn a_program_that_the_system_refuses_is_blocked() {
        let blocked = |err: io::Error| {
            let error = AacProgram::at("/app/streamline-ffmpeg").start_error(&err);
            matches!(error, AacError::Blocked(_))
        };
        assert!(blocked(ErrorKind::PermissionDenied.into()));
        assert!(!blocked(ErrorKind::OutOfMemory.into()));
        #[cfg(windows)]
        for code in [5, 225, 226, 1260, 4551] {
            assert!(blocked(io::Error::from_raw_os_error(code)), "{code}");
        }
    }
}
