//! The `songs` table: the music library.

use sha2::{Digest, Sha256};

/// The `songs` key: the first 32 hex digits of SHA-256 over `path|size|mtime`, so a file
/// that changes on disk gets a new id. `file_mtime` is in milliseconds.
pub fn song_id(path: &str, file_size: i64, file_mtime: i64) -> String {
    let digest = Sha256::digest(format!("{path}|{file_size}|{file_mtime}"));
    digest[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn song_id_hashes_path_size_and_mtime() {
        assert_eq!(
            song_id("/music/a.mp3", 1024, 1_700_000_000_000),
            "d2cb26a4358f79c069d3542f5dfec22b"
        );
    }

    #[test]
    fn song_id_changes_with_path_size_or_mtime() {
        let id = song_id("/a/b.mp3", 1024, 1_700_000_000);
        assert_eq!(id, song_id("/a/b.mp3", 1024, 1_700_000_000));
        assert_ne!(id, song_id("/a/c.mp3", 1024, 1_700_000_000));
        assert_ne!(id, song_id("/a/b.mp3", 1025, 1_700_000_000));
        assert_ne!(id, song_id("/a/b.mp3", 1024, 1_700_000_001));
    }
}
