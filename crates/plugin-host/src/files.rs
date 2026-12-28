//! How a module opens files, with the paths that every program uses.
//!
//! The library that has the rest of WASI gives a module a few folders, and keeps it inside them: a
//! link to a full path doesn't open. A module gets the whole computer (ADR 0002). So the folder that
//! it starts in, `/`, is only a sign here. The system finds the folder that a path is in, and the
//! library does the rest in that folder.
//!
//! All of it that can wait for a disk is on the threads for that of the runtime.

use std::borrow::Cow;
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use wasmtime::component::{HasSelf, Linker, Resource};
use wasmtime_wasi::filesystem::{Descriptor, Dir, WasiFilesystemView};
use wasmtime_wasi::p2::bindings::filesystem::preopens;
use wasmtime_wasi::p2::bindings::filesystem::types::{
    self, Advice, DescriptorFlags, DescriptorStat, DescriptorType, DirectoryEntry,
    DirectoryEntryStream, ErrorCode, HostDescriptor, HostDirectoryEntryStream, MetadataHashValue,
    NewTimestamp, OpenFlags, PathFlags,
};
use wasmtime_wasi::p2::{DynInputStream, DynOutputStream, FsError, FsResult};
use wasmtime_wasi::runtime::spawn_blocking;
use wasmtime_wasi::{FsPerms, OpenMode};

use crate::logic::InstanceState;

/// The current folder of a module, without its first `/`. The SDK sets it, so a path that isn't full
/// starts with it. Without that a module would leave the `/` out, and `list.txt` would be `/list.txt`.
const NOT_A_FULL_PATH: &str = "streamline:not-a-full-path";

/// Has the place of the files of the library.
pub(crate) fn link(linker: &mut Linker<InstanceState>) -> wasmtime::Result<()> {
    linker.allow_shadowing(true);
    types::add_to_linker::<_, HasSelf<InstanceState>>(linker, |state| state)?;
    preopens::add_to_linker::<_, HasSelf<InstanceState>>(linker, |state| state)?;
    linker.allow_shadowing(false);
    Ok(())
}

/// The folder that every module starts in. Nothing ever looks in this one.
pub(crate) fn root() -> io::Result<Dir> {
    let any_file = File::open(if cfg!(windows) { "NUL" } else { "/" })?;
    Ok(folder(any_file))
}

fn folder(file: File) -> Dir {
    Dir::new(file, FsPerms::ReadWrite, OpenMode::READ, false)
}

/// Whether a function is about a link itself or about what it points to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Links {
    Kept,
    Followed,
}

impl From<PathFlags> for Links {
    fn from(flags: PathFlags) -> Self {
        if flags.contains(PathFlags::SYMLINK_FOLLOW) {
            Links::Followed
        } else {
            Links::Kept
        }
    }
}

/// A folder that the library knows, and a path in it.
struct Place {
    folder: u32,
    path: String,
    /// The folder is only open for one call.
    is_temporary: bool,
}

impl Place {
    fn folder(&self) -> Resource<Descriptor> {
        Resource::new_borrow(self.folder)
    }

    fn path(&self) -> String {
        self.path.clone()
    }
}

/// As the system knows the path. `None` when it isn't full.
fn full_path(path: &str) -> Option<PathBuf> {
    if cfg!(windows) {
        let path = PathBuf::from(for_windows(path));
        path.is_absolute().then_some(path)
    } else {
        let is_full = !path.starts_with(NOT_A_FULL_PATH);
        is_full.then(|| Path::new("/").join(path))
    }
}

/// What is a full path for Windows isn't one for the standard library of a module, so it can have the
/// current folder in front of it.
fn for_windows(path: &str) -> String {
    let short = path.strip_prefix(NOT_A_FULL_PATH);
    let path = short.map_or(path, |path| path.trim_start_matches('/'));
    path.replace('/', r"\")
}

/// Opens the folder that a path is in, and gives its name there.
fn find(path: &Path, links: Links) -> Result<(Dir, String), ErrorCode> {
    // With a slash at the end the system says what a link points to, and not that it is one.
    let mut path = Cow::Borrowed(path.components().as_path());
    if links == Links::Followed && path.is_symlink() {
        path = Cow::Owned(fs::canonicalize(&path)?);
    }
    let (parent, name) = match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => (parent, name.to_str()),
        _ => (&*path, Some(".")),
    };
    let name = name.ok_or(ErrorCode::IllegalByteSequence)?;
    Ok((folder(open_folder(parent)?), name.to_owned()))
}

/// Also one that the user can't list, as long as they can open what is in it.
#[cfg(target_os = "linux")]
fn open_folder(path: &Path) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, open};

    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
    Ok(open(path, flags, Mode::empty())?.into())
}

#[cfg(target_os = "macos")]
fn open_folder(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;

    let mut options = File::options();
    options.read(true).custom_flags(libc::O_DIRECTORY);
    options.open(path)
}

#[cfg(windows)]
fn open_folder(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;

    let mut options = File::options();
    options.read(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    options.open(path)
}

/// Does something that the library isn't needed for.
async fn on_disk<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> FsResult<T> {
    spawn_blocking(work).await.map_err(|err| match err.kind() {
        // The library doesn't know this one, and a module may copy the file then.
        ErrorKind::CrossesDevices => ErrorCode::CrossDevice.into(),
        _ => err.into(),
    })
}

impl InstanceState {
    /// The full path that a function is about. `None` when it is about something in a folder that the
    /// module opened itself, which the library does.
    async fn full_path(
        &mut self,
        folder: &Resource<Descriptor>,
        path: &str,
    ) -> FsResult<Option<PathBuf>> {
        // Windows doesn't delete a folder with a file in it that is still open.
        while let Some(closing) = self.wasi.closing.pop() {
            closing.await;
        }
        let root = &self.wasi.root.dir;
        match self.wasi.table.get(folder)? {
            Descriptor::Dir(folder) if Arc::ptr_eq(&folder.dir, root) => {}
            _ => return Ok(None),
        }
        if let Some(path) = full_path(path) {
            return Ok(Some(path));
        }
        // The error itself can't have a text.
        self.log().warn_once(
            "a module opens a path that isn't full, which is an error. A full one starts with / or, \
             on Windows, with a drive or a server",
        );
        Err(ErrorCode::Invalid.into())
    }

    /// Where the library finds this path. After the call, [`Self::leave`] it.
    async fn find(
        &mut self,
        folder: &Resource<Descriptor>,
        path: String,
        links: Links,
    ) -> FsResult<Place> {
        let Some(path) = self.full_path(folder, &path).await? else {
            return Ok(Place {
                folder: folder.rep(),
                path,
                is_temporary: false,
            });
        };
        let (folder, path) = spawn_blocking(move || find(&path, links)).await?;
        let folder = self.wasi.table.push(Descriptor::Dir(folder))?;
        Ok(Place {
            folder: folder.rep(),
            path,
            is_temporary: true,
        })
    }

    async fn leave(&mut self, place: Place) -> FsResult<()> {
        if place.is_temporary {
            let folder = Resource::<Descriptor>::new_own(place.folder);
            let folder = self.wasi.table.delete(folder)?;
            spawn_blocking(move || drop(folder)).await;
        }
        Ok(())
    }
}

impl preopens::Host for InstanceState {
    fn get_directories(&mut self) -> wasmtime::Result<Vec<(Resource<Descriptor>, String)>> {
        let root = Descriptor::Dir(self.wasi.root.clone());
        Ok(vec![(self.wasi.table.push(root)?, "/".to_owned())])
    }
}

impl types::Host for InstanceState {
    fn convert_error_code(&mut self, err: FsError) -> wasmtime::Result<ErrorCode> {
        self.filesystem().convert_error_code(err)
    }

    fn filesystem_error_code(
        &mut self,
        err: Resource<wasmtime::Error>,
    ) -> wasmtime::Result<Option<ErrorCode>> {
        self.filesystem().filesystem_error_code(err)
    }
}

impl HostDescriptor for InstanceState {
    async fn open_at(
        &mut self,
        folder: Resource<Descriptor>,
        links: PathFlags,
        path: String,
        how: OpenFlags,
        flags: DescriptorFlags,
    ) -> FsResult<Resource<Descriptor>> {
        let place = self.find(&folder, path, links.into()).await?;
        let mut library = self.filesystem();
        let opened = library.open_at(place.folder(), links, place.path(), how, flags);
        let opened = opened.await;
        self.leave(place).await?;
        opened
    }

    async fn stat_at(
        &mut self,
        folder: Resource<Descriptor>,
        links: PathFlags,
        path: String,
    ) -> FsResult<DescriptorStat> {
        if path == NOT_A_FULL_PATH {
            // Only a folder can be the current one.
            return Ok(DescriptorStat {
                type_: DescriptorType::Directory,
                link_count: 1,
                size: 0,
                data_access_timestamp: None,
                data_modification_timestamp: None,
                status_change_timestamp: None,
            });
        }
        let place = self.find(&folder, path, links.into()).await?;
        let mut library = self.filesystem();
        let stat = library.stat_at(place.folder(), links, place.path()).await;
        self.leave(place).await?;
        stat
    }

    async fn metadata_hash_at(
        &mut self,
        folder: Resource<Descriptor>,
        links: PathFlags,
        path: String,
    ) -> FsResult<MetadataHashValue> {
        if path == NOT_A_FULL_PATH {
            return Ok(MetadataHashValue { lower: 0, upper: 0 });
        }
        let place = self.find(&folder, path, links.into()).await?;
        let mut library = self.filesystem();
        let hash = library.metadata_hash_at(place.folder(), links, place.path());
        let hash = hash.await;
        self.leave(place).await?;
        hash
    }

    async fn set_times_at(
        &mut self,
        folder: Resource<Descriptor>,
        links: PathFlags,
        path: String,
        accessed: NewTimestamp,
        modified: NewTimestamp,
    ) -> FsResult<()> {
        let place = self.find(&folder, path, links.into()).await?;
        let mut library = self.filesystem();
        let set = library.set_times_at(place.folder(), links, place.path(), accessed, modified);
        let set = set.await;
        self.leave(place).await?;
        set
    }

    async fn create_directory_at(
        &mut self,
        folder: Resource<Descriptor>,
        path: String,
    ) -> FsResult<()> {
        match self.full_path(&folder, &path).await? {
            Some(path) => on_disk(|| fs::create_dir(path)).await,
            None => self.filesystem().create_directory_at(folder, path).await,
        }
    }

    async fn remove_directory_at(
        &mut self,
        folder: Resource<Descriptor>,
        path: String,
    ) -> FsResult<()> {
        match self.full_path(&folder, &path).await? {
            Some(path) => on_disk(|| fs::remove_dir(path)).await,
            None => self.filesystem().remove_directory_at(folder, path).await,
        }
    }

    async fn unlink_file_at(&mut self, folder: Resource<Descriptor>, path: String) -> FsResult<()> {
        match self.full_path(&folder, &path).await? {
            Some(path) => on_disk(|| fs::remove_file(path)).await,
            None => self.filesystem().unlink_file_at(folder, path).await,
        }
    }

    async fn rename_at(
        &mut self,
        old_folder: Resource<Descriptor>,
        old_path: String,
        new_folder: Resource<Descriptor>,
        new_path: String,
    ) -> FsResult<()> {
        let old = self.full_path(&old_folder, &old_path).await?;
        let new = self.full_path(&new_folder, &new_path).await?;
        match (old, new) {
            (Some(old), Some(new)) => on_disk(|| fs::rename(old, new)).await,
            (None, None) => {
                let mut library = self.filesystem();
                library
                    .rename_at(old_folder, old_path, new_folder, new_path)
                    .await
            }
            // The standard library never asks this.
            _ => Err(ErrorCode::Unsupported.into()),
        }
    }

    async fn link_at(
        &mut self,
        old_folder: Resource<Descriptor>,
        links: PathFlags,
        old_path: String,
        new_folder: Resource<Descriptor>,
        new_path: String,
    ) -> FsResult<()> {
        let old = self.full_path(&old_folder, &old_path).await?;
        let new = self.full_path(&new_folder, &new_path).await?;
        match (old, new) {
            (Some(old), Some(new)) => on_disk(|| fs::hard_link(old, new)).await,
            (None, None) => {
                let mut library = self.filesystem();
                library
                    .link_at(old_folder, links, old_path, new_folder, new_path)
                    .await
            }
            // The standard library never asks this.
            _ => Err(ErrorCode::Unsupported.into()),
        }
    }

    async fn symlink_at(
        &mut self,
        folder: Resource<Descriptor>,
        to: String,
        path: String,
    ) -> FsResult<()> {
        let place = self.find(&folder, path, Links::Kept).await?;
        let mut library = self.filesystem();
        let linked = library.symlink_at(place.folder(), to, place.path()).await;
        self.leave(place).await?;
        linked
    }

    async fn readlink_at(
        &mut self,
        folder: Resource<Descriptor>,
        path: String,
    ) -> FsResult<String> {
        if path == NOT_A_FULL_PATH {
            return Err(ErrorCode::Invalid.into());
        }
        match self.full_path(&folder, &path).await? {
            Some(path) => {
                let to = on_disk(|| fs::read_link(path)).await?;
                let to = to.into_os_string().into_string();
                to.map_err(|_| ErrorCode::IllegalByteSequence.into())
            }
            None => self.filesystem().readlink_at(folder, path).await,
        }
    }

    /// Closing a file can wait for its disk too.
    fn drop(&mut self, descriptor: Resource<Descriptor>) -> wasmtime::Result<()> {
        let descriptor = self.wasi.table.delete(descriptor)?;
        let closing = spawn_blocking(move || drop(descriptor));
        self.wasi.closing.push(closing);
        Ok(())
    }

    async fn advise(
        &mut self,
        file: Resource<Descriptor>,
        offset: u64,
        length: u64,
        advice: Advice,
    ) -> FsResult<()> {
        let mut library = self.filesystem();
        library.advise(file, offset, length, advice).await
    }

    async fn sync_data(&mut self, file: Resource<Descriptor>) -> FsResult<()> {
        self.filesystem().sync_data(file).await
    }

    async fn sync(&mut self, file: Resource<Descriptor>) -> FsResult<()> {
        self.filesystem().sync(file).await
    }

    async fn get_flags(&mut self, file: Resource<Descriptor>) -> FsResult<DescriptorFlags> {
        self.filesystem().get_flags(file).await
    }

    async fn get_type(&mut self, file: Resource<Descriptor>) -> FsResult<DescriptorType> {
        self.filesystem().get_type(file).await
    }

    async fn set_size(&mut self, file: Resource<Descriptor>, size: u64) -> FsResult<()> {
        self.filesystem().set_size(file, size).await
    }

    async fn set_times(
        &mut self,
        file: Resource<Descriptor>,
        accessed: NewTimestamp,
        modified: NewTimestamp,
    ) -> FsResult<()> {
        self.filesystem().set_times(file, accessed, modified).await
    }

    async fn read(
        &mut self,
        file: Resource<Descriptor>,
        length: u64,
        offset: u64,
    ) -> FsResult<(Vec<u8>, bool)> {
        self.filesystem().read(file, length, offset).await
    }

    async fn write(
        &mut self,
        file: Resource<Descriptor>,
        bytes: Vec<u8>,
        offset: u64,
    ) -> FsResult<u64> {
        self.filesystem().write(file, bytes, offset).await
    }

    fn read_via_stream(
        &mut self,
        file: Resource<Descriptor>,
        offset: u64,
    ) -> FsResult<Resource<DynInputStream>> {
        self.filesystem().read_via_stream(file, offset)
    }

    fn write_via_stream(
        &mut self,
        file: Resource<Descriptor>,
        offset: u64,
    ) -> FsResult<Resource<DynOutputStream>> {
        self.filesystem().write_via_stream(file, offset)
    }

    fn append_via_stream(
        &mut self,
        file: Resource<Descriptor>,
    ) -> FsResult<Resource<DynOutputStream>> {
        self.filesystem().append_via_stream(file)
    }

    async fn read_directory(
        &mut self,
        folder: Resource<Descriptor>,
    ) -> FsResult<Resource<DirectoryEntryStream>> {
        self.filesystem().read_directory(folder).await
    }

    async fn stat(&mut self, file: Resource<Descriptor>) -> FsResult<DescriptorStat> {
        self.filesystem().stat(file).await
    }

    async fn is_same_object(
        &mut self,
        one: Resource<Descriptor>,
        other: Resource<Descriptor>,
    ) -> wasmtime::Result<bool> {
        self.filesystem().is_same_object(one, other).await
    }

    async fn metadata_hash(&mut self, file: Resource<Descriptor>) -> FsResult<MetadataHashValue> {
        self.filesystem().metadata_hash(file).await
    }
}

impl HostDirectoryEntryStream for InstanceState {
    /// Leaves out a name that isn't valid text, which the library makes an error of.
    async fn read_directory_entry(
        &mut self,
        entries: Resource<DirectoryEntryStream>,
    ) -> FsResult<Option<DirectoryEntry>> {
        loop {
            let entries = Resource::new_borrow(entries.rep());
            let entry = self.filesystem().read_directory_entry(entries).await;
            let is_not_text =
                |err: &FsError| matches!(err.downcast_ref(), Some(ErrorCode::IllegalByteSequence));
            if !entry.as_ref().is_err_and(is_not_text) {
                return entry;
            }
        }
    }

    fn drop(&mut self, entries: Resource<DirectoryEntryStream>) -> wasmtime::Result<()> {
        HostDirectoryEntryStream::drop(&mut self.filesystem(), entries)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// `create_dir_all` asks for the folders above a path until one is there. The standard library of a
    /// module finds them like the one of this system does.
    #[test]
    fn a_module_goes_up_a_path_of_windows_by_its_slashes() {
        let folders_above = |path: &str| -> Vec<String> {
            let folders = Path::new(path).ancestors().skip(1);
            let folders = folders.map(|folder| folder.to_str().unwrap());
            folders
                .take_while(|folder| !folder.is_empty())
                .map(|folder| for_windows(&format!("{NOT_A_FULL_PATH}/{folder}")))
                .collect()
        };

        assert_eq!(
            folders_above("C:/Users/alice/music"),
            [r"C:\Users\alice", r"C:\Users", "C:"]
        );
        assert_eq!(
            folders_above(r"\\server/music/2026/december"),
            [r"\\server\music\2026", r"\\server\music", r"\\server"]
        );
        // This is why the docs say to write a path with slashes.
        assert!(folders_above(r"C:\Users\alice\music").is_empty());
        assert_eq!(folders_above(r"C:\Users\alice/music"), [r"C:\Users\alice"]);
    }
}
