use std::io;
use std::path::Path;

use streamline_core::toasts::Toast;

/// Why a file can't be played.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    /// The file can't be opened or read: it is missing, or the disk or share fails.
    Io(io::ErrorKind),
    /// The file has no bytes.
    Empty,
    /// The file ends before its headers do, or before its audio starts.
    Truncated,
    /// No reader knows the file's format: it isn't audio, or it is a format that isn't built in.
    Unsupported,
    /// The format is known, but the audio in it is encoded with a codec that isn't built in.
    UnsupportedCodec,
    /// The file is an audio file without audio in it.
    NoAudio,
    /// The headers are invalid, or the audio is too damaged to decode.
    Corrupt,
}

impl LoadError {
    /// The reason as a code for other modules and the webview: `missing`, `unreadable`, `empty`,
    /// `truncated`, `unsupported`, `unsupported_codec`, `no_audio` or `corrupt`.
    pub fn reason(&self) -> &'static str {
        match self {
            LoadError::Io(io::ErrorKind::NotFound) => "missing",
            LoadError::Io(_) => "unreadable",
            LoadError::Empty => "empty",
            LoadError::Truncated => "truncated",
            LoadError::Unsupported => "unsupported",
            LoadError::UnsupportedCodec => "unsupported_codec",
            LoadError::NoAudio => "no_audio",
            LoadError::Corrupt => "corrupt",
        }
    }

    /// The toast that tells the user why `path` didn't load. It names the file, not the folder.
    pub fn toast(&self, path: &Path) -> Toast {
        let file = path.file_name().unwrap_or(path.as_os_str());
        Toast::error(format!("deck_load_failed_{}", self.reason()))
            .param("file", file.to_string_lossy())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    const REASONS: [(LoadError, &str); 8] = [
        (
            LoadError::Io(io::ErrorKind::NotFound),
            "deck_load_failed_missing",
        ),
        (
            LoadError::Io(io::ErrorKind::PermissionDenied),
            "deck_load_failed_unreadable",
        ),
        (LoadError::Empty, "deck_load_failed_empty"),
        (LoadError::Truncated, "deck_load_failed_truncated"),
        (LoadError::Unsupported, "deck_load_failed_unsupported"),
        (
            LoadError::UnsupportedCodec,
            "deck_load_failed_unsupported_codec",
        ),
        (LoadError::NoAudio, "deck_load_failed_no_audio"),
        (LoadError::Corrupt, "deck_load_failed_corrupt"),
    ];

    #[test]
    fn a_failed_load_toasts_an_error_that_names_the_file() {
        for (reason, message_key) in REASONS {
            let toast = reason.toast(Path::new("/music/shows/jingle.mp3"));

            let expected = Toast::error(message_key).param("file", "jingle.mp3");
            assert_eq!(toast, expected, "{reason:?}");
        }
    }

    #[test]
    fn each_reason_has_a_code_that_its_toast_is_named_after() {
        for (reason, message_key) in REASONS {
            assert_eq!(
                format!("deck_load_failed_{}", reason.reason()),
                message_key,
                "{reason:?}"
            );
        }
    }

    #[test]
    fn a_path_without_a_file_name_is_named_in_full() {
        let toast = LoadError::Corrupt.toast(Path::new("/"));

        assert_eq!(
            toast,
            Toast::error("deck_load_failed_corrupt").param("file", "/")
        );
    }

    #[test]
    fn every_toast_has_a_message_in_both_languages() {
        let messages_dir =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/desktop/ui/messages");
        for language in ["en", "nl"] {
            let messages =
                fs::read_to_string(messages_dir.join(format!("{language}.json"))).unwrap();
            for (reason, message_key) in REASONS {
                assert!(
                    messages.contains(&format!("\"{message_key}\": \"")),
                    "{language} has no message for {reason:?}"
                );
            }
        }
    }
}
