use std::fs;
use std::io::{self, Write};
use std::path::Path;

use tempfile::NamedTempFile;

/// Writes a file of the cache. It is complete or absent, also after a crash or on a full disk: a
/// reader never sees half of it.
pub(crate) fn write_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let directory = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(directory)?;
    let mut file = NamedTempFile::new_in(directory)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    // `persist` can't replace a file on Windows that is being served, and `rename` can.
    let temporary = file.into_temp_path().keep().map_err(|err| err.error)?;
    fs::rename(&temporary, path).inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::Read;

    use super::*;

    #[test]
    fn a_file_that_is_being_served_can_be_replaced() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("art/64/song.jpg");
        write_file(&path, b"before").unwrap();
        let mut served = File::open(&path).unwrap();

        write_file(&path, b"after").unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"after");
        let mut read = Vec::new();
        served.read_to_end(&mut read).unwrap();
        assert_eq!(read, b"before");
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn a_write_that_fails_leaves_nothing_behind() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("song.jpg");
        fs::create_dir_all(path.join("in the way")).unwrap();

        assert!(write_file(&path, b"after").is_err());

        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}
