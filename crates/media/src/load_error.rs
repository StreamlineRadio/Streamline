use std::io;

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
    /// The deck didn't try the file: as many earlier loads as it runs still hang in a read.
    Busy,
}

impl LoadError {
    /// The reason as a code for other modules and the webview: `missing`, `unreadable`, `empty`,
    /// `truncated`, `unsupported`, `unsupported_codec`, `no_audio`, `corrupt` or `busy`. The
    /// webview shows the message `deck_load_failed_<code>`.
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
            LoadError::Busy => "busy",
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::*;

    const REASONS: [(LoadError, &str); 9] = [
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
        (LoadError::Busy, "deck_load_failed_busy"),
    ];

    #[test]
    fn each_reason_has_a_code_that_its_message_is_named_after() {
        for (reason, message_key) in REASONS {
            assert_eq!(
                format!("deck_load_failed_{}", reason.reason()),
                message_key,
                "{reason:?}"
            );
        }
    }

    #[test]
    fn every_reason_has_a_message_in_both_languages() {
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
