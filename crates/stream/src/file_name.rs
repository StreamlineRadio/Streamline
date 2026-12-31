//! Whether an open file still has a name in a folder. It has none once it is deleted, while the
//! writes to it go on. The one place of the crate that calls Windows itself, with unsafe code.

use std::fs::File;
use std::io;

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
