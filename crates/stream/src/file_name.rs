//! Whether an open file still has a name in a folder, and the way to take it away. It has none once
//! it is deleted, while the writes to it go on. The one place of the crate that calls Windows
//! itself, with unsafe code.

use std::fs::File;
use std::io;
use std::path::Path;

#[cfg(unix)]
pub(crate) fn has_a_name(file: &File) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;

    Ok(file.metadata()?.nlink() > 0)
}

/// The safe calls of the crates we have only give the number of names. That is still 1 on a USB
/// stick, where a deleted file goes once it is closed.
#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) fn has_a_name(file: &File) -> io::Result<bool> {
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::Storage::FileSystem::{
        FILE_STANDARD_INFO, FileStandardInfo, GetFileInformationByHandleEx,
    };

    let mut info = FILE_STANDARD_INFO::default();
    // SAFETY: `file` keeps the handle open during the call. The call writes a `FILE_STANDARD_INFO`,
    // for this class, into the one that the pointer and the size are of, and keeps no pointer.
    let succeeded = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileStandardInfo,
            (&raw mut info).cast(),
            size_of::<FILE_STANDARD_INFO>() as u32,
        )
    };
    if succeeded == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info.NumberOfLinks > 0 && !info.DeletePending)
}

/// Removes the open file that is at `path`.
#[cfg(unix)]
pub(crate) fn remove_file(_file: &File, path: &Path) -> io::Result<()> {
    std::fs::remove_file(path)
}

/// Removes the open file, and never another one that is at `path` by now: some network shares give
/// all files the same id, so nobody can tell. The file goes when its last handle is closed.
///
/// The right to delete comes with a second handle. If `file` had it from the start, most programs
/// couldn't play a recording that still runs: Windows only opens a file next to a handle with that
/// right for those that allow it.
#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) fn remove_file(file: &File, _path: &Path) -> io::Result<()> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_DISPOSITION_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FileDispositionInfo, ReOpenFile, SetFileInformationByHandle,
    };

    // SAFETY: `file` keeps its handle open during the call.
    let handle = unsafe {
        ReOpenFile(
            file.as_raw_handle(),
            DELETE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            0,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the handle is open, and only known here.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: `handle` is open during the call. The call reads a `FILE_DISPOSITION_INFO`, for this
    // class, from the one that the pointer and the size are of, and keeps no pointer.
    let succeeded = unsafe {
        SetFileInformationByHandle(
            handle.as_raw_handle(),
            FileDispositionInfo,
            (&raw const info).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if succeeded == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use std::fs;

    use super::*;

    /// As on a share where nobody can tell that it is another file.
    #[test]
    fn another_file_at_the_path_stays() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("show");
        let file = File::create(&path).unwrap();
        fs::rename(&path, folder.path().join("moved")).unwrap();
        fs::write(&path, "another show").unwrap();

        remove_file(&file, &path).unwrap();

        drop(file);
        assert_eq!(fs::read_to_string(&path).unwrap(), "another show");
        assert!(!folder.path().join("moved").exists());
    }
}
