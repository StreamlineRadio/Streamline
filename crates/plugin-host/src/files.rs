//! How a module opens files, with the paths that every program uses.
//!
//! The library that has the rest of WASI gives a module a few folders, and keeps it inside them: a
//! link to a full path doesn't open. A module gets the whole computer (ADR 0002). So the folder that
//! it starts in, `/`, is only a sign here. The system finds the folder that a path is in, and the
//! library does the rest in that folder.
//!
//! All of it that can wait for a disk is a file call (see `file_calls.rs`), and closing a file is one
//! too.

use std::borrow::Cow;
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use tokio::runtime::Handle;
use wasmtime::component::{HasSelf, Linker, Resource, ResourceTable};
use wasmtime_wasi::filesystem::{Descriptor, Dir, WasiFilesystemCtx, WasiFilesystemCtxView};
use wasmtime_wasi::p2::bindings::filesystem::preopens;
use wasmtime_wasi::p2::bindings::filesystem::types::{
    self, Advice, DescriptorFlags, DescriptorStat, DescriptorType, DirectoryEntry,
    DirectoryEntryStream, ErrorCode, HostDescriptor, HostDirectoryEntryStream, MetadataHashValue,
    NewTimestamp, OpenFlags, PathFlags,
};
use wasmtime_wasi::p2::{DynInputStream, DynOutputStream, FsError, FsResult, ReaddirIterator};
use wasmtime_wasi::{FsPerms, OpenMode, WasiCtx};

use crate::file_calls::PluginCalls;
use crate::file_streams::{Reader, To, Writer};
use crate::logic::InstanceState;
use crate::wasi::{OpenPlace, Wasi};

/// The current folder of a module, without its first `/`. The SDK sets it, so a path that isn't full
/// starts with it. Without that a module would leave the `/` out, and `list.txt` would be `/list.txt`.
const NOT_A_FULL_PATH: &str = "streamline:not-a-full-path";

/// Has the place of the files of the library.
pub(crate) fn link(linker: &mut Linker<InstanceState>) -> wasmtime::Result<()> {
    linker.allow_shadowing(true);
    types::add_to_linker::<_, HasSelf<Wasi>>(linker, |state| &mut state.wasi)?;
    preopens::add_to_linker::<_, HasSelf<Wasi>>(linker, |state| &mut state.wasi)?;
    linker.allow_shadowing(false);
    Ok(())
}

/// The folder that every module starts in. Nothing ever looks in this one.
pub(crate) fn root() -> io::Result<Dir> {
    let any_file = File::open(if cfg!(windows) { "NUL" } else { "/" })?;
    Ok(folder(any_file))
}

fn folder(file: File) -> Dir {
    Dir::new(file, FsPerms::ReadWrite, OpenMode::READ, true)
}

/// The library in one file call. It does everything on the thread that it is called on.
pub(crate) struct Library {
    files: WasiFilesystemCtx,
    pub(crate) table: ResourceTable,
}

impl Library {
    pub(crate) fn new() -> Self {
        static FILES: LazyLock<WasiFilesystemCtx> = LazyLock::new(|| {
            let mut library = WasiCtx::builder();
            library.allow_blocking_current_thread(true);
            library.build().filesystem().clone()
        });
        Library {
            files: FILES.clone(),
            table: ResourceTable::new(),
        }
    }

    pub(crate) fn view(&mut self) -> WasiFilesystemCtxView<'_> {
        WasiFilesystemCtxView {
            ctx: &mut self.files,
            table: &mut self.table,
        }
    }

    pub(crate) fn add(&mut self, file: &OpenFile) -> FsResult<Resource<Descriptor>> {
        Ok(self.table.push(file.descriptor().clone())?)
    }

    /// Only for the thread of a file call.
    pub(crate) fn wait_for<T>(work: impl Future<Output = T>) -> T {
        Handle::current().block_on(work)
    }

    fn run<T>(
        &mut self,
        work: impl AsyncFnOnce(&mut WasiFilesystemCtxView<'_>) -> FsResult<T>,
    ) -> FsResult<T> {
        Self::wait_for(work(&mut self.view()))
    }
}

/// A file or a folder that a module opened. The module, its streams and the calls for the file share it,
/// and the last one of them has it closed in a file call.
pub(crate) struct OpenFile {
    /// Always there until it closes.
    open: Option<Open>,
    path: PathBuf,
    calls: Arc<PluginCalls>,
}

struct Open {
    descriptor: Descriptor,
    /// Says that the file is closed when it is dropped, so it comes last.
    place: Option<OpenPlace>,
}

impl OpenFile {
    pub(crate) fn new(
        descriptor: Descriptor,
        path: PathBuf,
        place: Option<OpenPlace>,
        calls: Arc<PluginCalls>,
    ) -> Self {
        OpenFile {
            open: Some(Open { descriptor, place }),
            path,
            calls,
        }
    }

    fn open(&self) -> &Open {
        self.open.as_ref().expect("only the end takes it")
    }

    fn descriptor(&self) -> &Descriptor {
        &self.open().descriptor
    }

    pub(crate) fn calls(&self) -> &Arc<PluginCalls> {
        &self.calls
    }
}

impl Drop for OpenFile {
    fn drop(&mut self) {
        // When the app quits first, nobody closes it. This thread would wait for its disk.
        let open = ManuallyDrop::new(self.open.take());
        self.calls
            .run_later(move || drop(ManuallyDrop::into_inner(open)));
    }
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

/// What a function is about.
enum Target {
    Full(PathBuf),
    /// In a folder that the module opened itself.
    In(Arc<OpenFile>, String),
}

impl Target {
    fn path(&self) -> PathBuf {
        match self {
            Target::Full(path) => path.clone(),
            Target::In(folder, path) => folder.path.join(path),
        }
    }

    /// The folder that it is in, and its name there.
    fn find(&self, links: Links) -> FsResult<(Descriptor, String)> {
        Ok(match self {
            Target::Full(path) => find(path, links)?,
            Target::In(folder, path) => (folder.descriptor().clone(), path.clone()),
        })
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
/// current folder in front of it. The folder above `C:/a.mp3` is `C:` there, which for Windows isn't the
/// drive but the current folder on it. The folder above `//server/music/a.mp3` is `//server/music`, and
/// not every call of Windows takes the name of a share without a `\` after it.
fn for_windows(path: &str) -> String {
    let short = path.strip_prefix(NOT_A_FULL_PATH);
    let path = short.map_or(path, |path| path.trim_start_matches('/'));
    let path = path.replace('/', r"\");
    let is_drive = path.len() == 2 && path.ends_with(':');
    let share = path.strip_prefix(r"\\").and_then(|it| it.split_once('\\'));
    let is_share = share.is_some_and(|(_, share)| !share.is_empty() && !share.contains('\\'));
    path + if is_drive || is_share { r"\" } else { "" }
}

/// Opens the folder that a path is in, and gives its name there.
fn find(path: &Path, links: Links) -> Result<(Descriptor, String), ErrorCode> {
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
    let folder = Descriptor::Dir(folder(open_folder(parent)?));
    Ok((folder, name.to_owned()))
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

/// What a module still has to read of a folder.
type Entries = Box<dyn Iterator<Item = FsResult<DirectoryEntry>> + Send>;

/// For Windows, where the library can't list a folder on a network (see `Wasi::on_disk`). Leaves out a
/// name that isn't valid text, because a module can't use it.
fn list(folder: &Path) -> io::Result<Vec<DirectoryEntry>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if let Ok(name) = entry.file_name().into_string() {
            let type_ = entry.file_type().map_or(DescriptorType::Unknown, type_of);
            entries.push(DirectoryEntry { type_, name });
        }
    }
    Ok(entries)
}

fn type_of(file: fs::FileType) -> DescriptorType {
    if file.is_dir() {
        DescriptorType::Directory
    } else if file.is_symlink() {
        DescriptorType::SymbolicLink
    } else if file.is_file() {
        DescriptorType::RegularFile
    } else {
        DescriptorType::Unknown
    }
}

/// Also a link to a folder, which Windows only deletes as a folder. What it points to stays.
pub(crate) fn remove_file(path: PathBuf) -> io::Result<()> {
    match fs::remove_file(&path) {
        Err(_) if cfg!(windows) && path.is_symlink() => fs::remove_dir(path),
        done => done,
    }
}

fn error_code(err: io::Error) -> ErrorCode {
    match err.kind() {
        // The library doesn't know this one, and a module may copy the file then.
        ErrorKind::CrossesDevices => ErrorCode::CrossDevice,
        _ => err.into(),
    }
}

impl Wasi {
    fn filesystem(&mut self) -> WasiFilesystemCtxView<'_> {
        WasiFilesystemCtxView {
            ctx: self.wasi_ctx.filesystem(),
            table: &mut self.table,
        }
    }

    fn add(&mut self, file: Arc<OpenFile>) -> wasmtime::Result<Resource<Descriptor>> {
        Ok(Resource::new_own(self.table.push(file)?.rep()))
    }

    fn opened(&self, file: &Resource<Descriptor>) -> FsResult<&Arc<OpenFile>> {
        let file = Resource::<Arc<OpenFile>>::new_borrow(file.rep());
        Ok(self.table.get(&file)?)
    }

    fn target(&self, folder: &Resource<Descriptor>, path: String) -> FsResult<Target> {
        let folder = self.opened(folder)?;
        if !Arc::ptr_eq(folder, &self.root) {
            return Ok(Target::In(Arc::clone(folder), path));
        }
        if let Some(path) = full_path(&path) {
            return Ok(Target::Full(path));
        }
        // The error itself can't have a text.
        self.warn_once(
            "a module opens a path that isn't full, which is an error. A full one starts with / or, \
             on Windows, with a drive or a server. For files of its own a module has a folder: \
             folders::own() of the SDK gives its path",
        );
        Err(ErrorCode::Invalid.into())
    }

    /// Has the library do something with an open file.
    async fn with_file<T: Send + 'static>(
        &mut self,
        file: &Resource<Descriptor>,
        work: impl AsyncFnOnce(&mut WasiFilesystemCtxView<'_>, Resource<Descriptor>) -> FsResult<T>
        + Send
        + 'static,
    ) -> FsResult<T> {
        let file = Arc::clone(self.opened(file)?);
        let work = move || {
            let mut library = Library::new();
            let file = library.add(&file)?;
            library.run(async |library| work(library, file).await)
        };
        self.calls.run(work).await
    }

    /// Has the library do something in the folder that the target is in.
    async fn in_folder<T: Send + 'static>(
        &mut self,
        target: Target,
        links: Links,
        work: impl AsyncFnOnce(
            &mut WasiFilesystemCtxView<'_>,
            Resource<Descriptor>,
            String,
        ) -> FsResult<T>
        + Send
        + 'static,
    ) -> FsResult<T> {
        let work = move || {
            let mut library = Library::new();
            let (folder, name) = target.find(links)?;
            let folder = library.table.push(folder)?;
            library.run(async |library| work(library, folder, name).await)
        };
        self.calls.run(work).await
    }

    /// Does something that the library is only needed for in a folder that the module opened itself. On
    /// Windows the library would ask the system for the path of that folder, and make `UNC\server\music`
    /// of one on a network, which is nowhere.
    async fn on_disk<T: Send + 'static>(
        &mut self,
        target: Target,
        at_path: fn(PathBuf) -> io::Result<T>,
        in_folder: impl AsyncFnOnce(
            &mut WasiFilesystemCtxView<'_>,
            Resource<Descriptor>,
            String,
        ) -> FsResult<T>
        + Send
        + 'static,
    ) -> FsResult<T> {
        if matches!(target, Target::In(..)) && !cfg!(windows) {
            return self.in_folder(target, Links::Kept, in_folder).await;
        }
        let done = self.calls.run(move || at_path(target.path())).await;
        done.map_err(|err| error_code(err).into())
    }

    /// The same for something that is about two paths.
    async fn on_two(
        &mut self,
        old: Target,
        new: Target,
        at_paths: fn(PathBuf, PathBuf) -> io::Result<()>,
        in_folders: impl AsyncFnOnce(
            &mut WasiFilesystemCtxView<'_>,
            Resource<Descriptor>,
            String,
            Resource<Descriptor>,
            String,
        ) -> FsResult<()>
        + Send
        + 'static,
    ) -> FsResult<()> {
        match (old, new) {
            (Target::In(old, old_name), Target::In(new, new_name)) if !cfg!(windows) => {
                let work = move || {
                    let mut library = Library::new();
                    let (old, new) = (library.add(&old)?, library.add(&new)?);
                    library.run(async |library| {
                        in_folders(library, old, old_name, new, new_name).await
                    })
                };
                self.calls.run(work).await
            }
            (old, new) => {
                let done = self.calls.run(move || at_paths(old.path(), new.path()));
                done.await.map_err(|err| error_code(err).into())
            }
        }
    }
}

impl preopens::Host for Wasi {
    fn get_directories(&mut self) -> wasmtime::Result<Vec<(Resource<Descriptor>, String)>> {
        let root = self.add(Arc::clone(&self.root))?;
        Ok(vec![(root, "/".to_owned())])
    }
}

impl types::Host for Wasi {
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

impl HostDescriptor for Wasi {
    async fn open_at(
        &mut self,
        folder: Resource<Descriptor>,
        links: PathFlags,
        path: String,
        how: OpenFlags,
        flags: DescriptorFlags,
    ) -> FsResult<Resource<Descriptor>> {
        let target = self.target(&folder, path)?;
        let path = target.path();
        // What the module wrote before is there then, also on a server.
        self.wait_for_closes(|closed| *closed == path).await;
        // WASI has no error of its own for too many files.
        let place = self.place_for_file(&path).await.ok_or(ErrorCode::Quota)?;
        let calls = Arc::clone(&self.calls);
        let open = async move |library: &mut WasiFilesystemCtxView<'_>, folder, name| {
            let opened = library.open_at(folder, links, name, how, flags).await?;
            let opened = library.table.delete(opened)?;
            Ok(OpenFile::new(opened, path, Some(place), calls))
        };
        let file = self.in_folder(target, links.into(), open).await?;
        self.add(Arc::new(file)).map_err(FsError::trap)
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
        let target = self.target(&folder, path)?;
        self.in_folder(target, links.into(), async move |library, folder, name| {
            library.stat_at(folder, links, name).await
        })
        .await
    }

    async fn metadata_hash_at(
        &mut self,
        folder: Resource<Descriptor>,
        links: PathFlags,
        path: String,
    ) -> FsResult<MetadataHashValue> {
        let unknown = MetadataHashValue { lower: 0, upper: 0 };
        if path == NOT_A_FULL_PATH {
            return Ok(unknown);
        }
        let target = self.target(&folder, path)?;
        let hash = self.in_folder(target, links.into(), async move |library, folder, name| {
            library.metadata_hash_at(folder, links, name).await
        });
        match hash.await {
            // The standard library asks this for every name in a list, and an error ends the list. Windows
            // has files that nobody may look at, such as `C:\pagefile.sys`.
            Err(err) if err.downcast_ref().is_some() => Ok(unknown),
            hash => hash,
        }
    }

    async fn set_times_at(
        &mut self,
        folder: Resource<Descriptor>,
        links: PathFlags,
        path: String,
        accessed: NewTimestamp,
        modified: NewTimestamp,
    ) -> FsResult<()> {
        let target = self.target(&folder, path)?;
        self.in_folder(target, links.into(), async move |library, folder, name| {
            let set = library.set_times_at(folder, links, name, accessed, modified);
            set.await
        })
        .await
    }

    async fn create_directory_at(
        &mut self,
        folder: Resource<Descriptor>,
        path: String,
    ) -> FsResult<()> {
        let target = self.target(&folder, path)?;
        self.on_disk(target, fs::create_dir, async |library, folder, name| {
            library.create_directory_at(folder, name).await
        })
        .await
    }

    async fn remove_directory_at(
        &mut self,
        folder: Resource<Descriptor>,
        path: String,
    ) -> FsResult<()> {
        let target = self.target(&folder, path)?;
        self.wait_for_all_closes().await;
        self.on_disk(target, fs::remove_dir, async |library, folder, name| {
            library.remove_directory_at(folder, name).await
        })
        .await
    }

    async fn unlink_file_at(&mut self, folder: Resource<Descriptor>, path: String) -> FsResult<()> {
        let target = self.target(&folder, path)?;
        self.wait_for_all_closes().await;
        self.on_disk(target, remove_file, async |library, folder, name| {
            library.unlink_file_at(folder, name).await
        })
        .await
    }

    async fn rename_at(
        &mut self,
        old_folder: Resource<Descriptor>,
        old_path: String,
        new_folder: Resource<Descriptor>,
        new_path: String,
    ) -> FsResult<()> {
        let old = self.target(&old_folder, old_path)?;
        let new = self.target(&new_folder, new_path)?;
        self.wait_for_all_closes().await;
        self.on_two(
            old,
            new,
            fs::rename,
            async |library, old, old_name, new, new_name| {
                library.rename_at(old, old_name, new, new_name).await
            },
        )
        .await
    }

    async fn link_at(
        &mut self,
        old_folder: Resource<Descriptor>,
        links: PathFlags,
        old_path: String,
        new_folder: Resource<Descriptor>,
        new_path: String,
    ) -> FsResult<()> {
        let old = self.target(&old_folder, old_path)?;
        let new = self.target(&new_folder, new_path)?;
        self.on_two(
            old,
            new,
            fs::hard_link,
            async move |library, old, old_name, new, new_name| {
                library.link_at(old, links, old_name, new, new_name).await
            },
        )
        .await
    }

    async fn symlink_at(
        &mut self,
        folder: Resource<Descriptor>,
        to: String,
        path: String,
    ) -> FsResult<()> {
        let target = self.target(&folder, path)?;
        self.in_folder(target, Links::Kept, async move |library, folder, name| {
            library.symlink_at(folder, to, name).await
        })
        .await
    }

    async fn readlink_at(
        &mut self,
        folder: Resource<Descriptor>,
        path: String,
    ) -> FsResult<String> {
        if path == NOT_A_FULL_PATH {
            return Err(ErrorCode::Invalid.into());
        }
        let target = self.target(&folder, path)?;
        let to = self.on_disk(target, fs::read_link, async |library, folder, name| {
            Ok(library.readlink_at(folder, name).await?.into())
        });
        let to = to.await?.into_os_string().into_string();
        to.map_err(|_| ErrorCode::IllegalByteSequence.into())
    }

    fn drop(&mut self, file: Resource<Descriptor>) -> wasmtime::Result<()> {
        let file = Resource::<Arc<OpenFile>>::new_own(file.rep());
        let file = self.table.delete(file)?;
        if let Some(place) = &file.open().place {
            self.is_done_with(place);
        }
        Ok(())
    }

    async fn advise(
        &mut self,
        file: Resource<Descriptor>,
        offset: u64,
        length: u64,
        advice: Advice,
    ) -> FsResult<()> {
        self.with_file(&file, async move |library, file| {
            library.advise(file, offset, length, advice).await
        })
        .await
    }

    async fn sync_data(&mut self, file: Resource<Descriptor>) -> FsResult<()> {
        self.with_file(&file, async |library, file| library.sync_data(file).await)
            .await
    }

    async fn sync(&mut self, file: Resource<Descriptor>) -> FsResult<()> {
        self.with_file(&file, async |library, file| library.sync(file).await)
            .await
    }

    async fn get_flags(&mut self, file: Resource<Descriptor>) -> FsResult<DescriptorFlags> {
        self.with_file(&file, async |library, file| library.get_flags(file).await)
            .await
    }

    async fn get_type(&mut self, file: Resource<Descriptor>) -> FsResult<DescriptorType> {
        self.with_file(&file, async |library, file| library.get_type(file).await)
            .await
    }

    async fn set_size(&mut self, file: Resource<Descriptor>, size: u64) -> FsResult<()> {
        self.with_file(&file, async move |library, file| {
            library.set_size(file, size).await
        })
        .await
    }

    async fn set_times(
        &mut self,
        file: Resource<Descriptor>,
        accessed: NewTimestamp,
        modified: NewTimestamp,
    ) -> FsResult<()> {
        self.with_file(&file, async move |library, file| {
            library.set_times(file, accessed, modified).await
        })
        .await
    }

    async fn read(
        &mut self,
        file: Resource<Descriptor>,
        length: u64,
        offset: u64,
    ) -> FsResult<(Vec<u8>, bool)> {
        self.with_file(&file, async move |library, file| {
            library.read(file, length, offset).await
        })
        .await
    }

    async fn write(
        &mut self,
        file: Resource<Descriptor>,
        bytes: Vec<u8>,
        offset: u64,
    ) -> FsResult<u64> {
        self.with_file(&file, async move |library, file| {
            library.write(file, bytes, offset).await
        })
        .await
    }

    fn read_via_stream(
        &mut self,
        file: Resource<Descriptor>,
        offset: u64,
    ) -> FsResult<Resource<DynInputStream>> {
        let reader = Reader::new(Arc::clone(self.opened(&file)?), offset)?;
        Ok(self.table.push(Box::new(reader) as DynInputStream)?)
    }

    fn write_via_stream(
        &mut self,
        file: Resource<Descriptor>,
        offset: u64,
    ) -> FsResult<Resource<DynOutputStream>> {
        let writer = Writer::new(Arc::clone(self.opened(&file)?), To::Offset(offset))?;
        Ok(self.table.push(Box::new(writer) as DynOutputStream)?)
    }

    fn append_via_stream(
        &mut self,
        file: Resource<Descriptor>,
    ) -> FsResult<Resource<DynOutputStream>> {
        let writer = Writer::new(Arc::clone(self.opened(&file)?), To::End)?;
        Ok(self.table.push(Box::new(writer) as DynOutputStream)?)
    }

    async fn read_directory(
        &mut self,
        folder: Resource<Descriptor>,
    ) -> FsResult<Resource<DirectoryEntryStream>> {
        let entries: Entries = if cfg!(windows) {
            let folder = Arc::clone(self.opened(&folder)?);
            let entries = self.calls.run(move || list(&folder.path)).await;
            Box::new(entries.map_err(error_code)?.into_iter().map(Ok))
        } else {
            let entries = self.with_file(&folder, async |library, folder| {
                let entries = library.read_directory(folder).await?;
                Ok::<ReaddirIterator, _>(library.table.delete(entries)?)
            });
            entries.await?.into_iter()
        };
        Ok(Resource::new_own(self.table.push(entries)?.rep()))
    }

    async fn stat(&mut self, file: Resource<Descriptor>) -> FsResult<DescriptorStat> {
        self.with_file(&file, async |library, file| library.stat(file).await)
            .await
    }

    async fn is_same_object(
        &mut self,
        one: Resource<Descriptor>,
        other: Resource<Descriptor>,
    ) -> wasmtime::Result<bool> {
        let other = Arc::clone(self.opened(&other)?);
        let is_same = self.with_file(&one, async move |library, one| {
            let other = library.table.push(other.descriptor().clone())?;
            let is_same = library.is_same_object(one, other).await;
            is_same.map_err(FsError::trap)
        });
        Ok(is_same.await?)
    }

    async fn metadata_hash(&mut self, file: Resource<Descriptor>) -> FsResult<MetadataHashValue> {
        self.with_file(&file, async |library, file| {
            library.metadata_hash(file).await
        })
        .await
    }
}

impl HostDirectoryEntryStream for Wasi {
    /// Leaves out a name that isn't valid text, which the library makes an error of.
    async fn read_directory_entry(
        &mut self,
        entries: Resource<DirectoryEntryStream>,
    ) -> FsResult<Option<DirectoryEntry>> {
        let entries = Resource::<Entries>::new_borrow(entries.rep());
        let is_not_text =
            |err: &FsError| matches!(err.downcast_ref(), Some(ErrorCode::IllegalByteSequence));
        let entries = self.table.get_mut(&entries)?;
        entries
            .find(|entry| !entry.as_ref().is_err_and(is_not_text))
            .transpose()
    }

    fn drop(&mut self, entries: Resource<DirectoryEntryStream>) -> wasmtime::Result<()> {
        let entries = Resource::<Entries>::new_own(entries.rep());
        drop(self.table.delete(entries)?);
        Ok(())
    }
}

/// With a file that takes long to close: a connection with something on its way that the other side doesn't
/// read.
#[cfg(all(test, target_os = "linux"))]
mod slow_close_tests {
    use std::io::Write;
    use std::net::{TcpListener, TcpStream};
    use std::os::fd::OwnedFd;
    use std::thread;
    use std::time::{Duration, Instant};

    use tempfile::NamedTempFile;
    use wasmtime_wasi::p2::bindings::io::streams::HostOutputStream;

    use super::*;
    use crate::wasi::{OPEN_OF_ONE_PLUGIN, OpenedFile};

    /// More than the most that anything here may wait for the file.
    const SLOW: Duration = Duration::from_secs(5);
    const AT_ONCE: Duration = Duration::from_millis(500);

    /// The file closes when the other side is dropped, or after [`SLOW`].
    fn slow_to_close() -> (File, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut file = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (other_side, _) = listener.accept().unwrap();
        rustix::net::sockopt::set_socket_linger(&file, Some(SLOW)).unwrap();
        file.set_nonblocking(true).unwrap();
        // The system still takes what there is room for on the other side.
        while file.write(&[0; 1 << 16]).is_ok() {
            while file.write(&[0; 1 << 16]).is_ok() {}
            thread::sleep(Duration::from_millis(20));
        }
        file.set_nonblocking(false).unwrap();
        (OwnedFd::from(file).into(), other_side)
    }

    impl Wasi {
        async fn add_file(&mut self, file: File, path: &Path) -> Resource<Descriptor> {
            let mode = OpenMode::READ | OpenMode::WRITE;
            let file = wasmtime_wasi::filesystem::File::new(file, FsPerms::ReadWrite, mode, true);
            let (place, calls) = (self.place_for_file(path).await, Arc::clone(&self.calls));
            let file = OpenFile::new(Descriptor::File(file), path.to_owned(), place, calls);
            self.add(Arc::new(file)).unwrap()
        }

        /// The folder that it starts in, and the path as the standard library of a module gives it.
        fn at(&mut self, path: &Path) -> (Resource<Descriptor>, String) {
            let root = preopens::Host::get_directories(self).unwrap().remove(0).0;
            (root, path.to_str().unwrap()[1..].to_owned())
        }

        async fn open_file(&mut self, path: &Path) -> FsResult<Resource<Descriptor>> {
            let (root, path) = self.at(path);
            let (how, flags) = (OpenFlags::empty(), DescriptorFlags::READ);
            self.open_at(root, PathFlags::empty(), path, how, flags)
                .await
        }

        async fn delete_file(&mut self, path: &Path) -> FsResult<()> {
            let (root, path) = self.at(path);
            self.unlink_file_at(root, path).await
        }

        /// The file is one of its own, or one that its background work had open when that was dropped.
        async fn waits_for_a_close(&mut self, of_work: bool, deletes: bool) -> bool {
            let path = NamedTempFile::new().unwrap().into_temp_path();
            let (file, other_side) = slow_to_close();
            if of_work {
                let mut work = self.work_of_a_test();
                work.add_file(file, &path).await;
                drop(work);
            } else {
                let file = self.add_file(file, &path).await;
                HostDescriptor::drop(self, file).unwrap();
            }
            let started = Instant::now();
            tokio::spawn(async {
                tokio::time::sleep(AT_ONCE).await;
                drop(other_side);
            });

            if deletes {
                self.delete_file(&path).await.unwrap();
            } else {
                self.open_file(&path).await.unwrap();
            }
            started.elapsed() >= AT_ONCE
        }
    }

    #[tokio::test]
    async fn a_file_that_doesnt_close_holds_up_no_other_file() {
        let mut wasi = Wasi::of_a_test();
        let (file, _other_side) = slow_to_close();
        let file = wasi.add_file(file, Path::new("/dead/a.txt")).await;
        HostDescriptor::drop(&mut wasi, file).unwrap();
        let other = NamedTempFile::new().unwrap();

        let started = Instant::now();
        wasi.open_file(other.path()).await.unwrap();
        assert!(started.elapsed() < AT_ONCE);
    }

    /// Windows doesn't delete a folder with an open file in it, and a server may have what the module wrote
    /// only when the file is closed.
    #[tokio::test]
    async fn deleting_files_and_opening_the_same_one_wait_until_a_file_is_closed() {
        let mut wasi = Wasi::of_a_test();
        for (of_work, deletes) in [(false, false), (false, true), (true, false), (true, true)] {
            // A process that another test starts just then has a copy of the file until it runs, and this
            // one closes at once.
            let mut tries = 1;
            while !wasi.waits_for_a_close(of_work, deletes).await {
                tries += 1;
                assert!(tries <= 4, "of work: {of_work}, deletes: {deletes}");
            }
        }
    }

    /// Nothing stops the system, so it can still make the file, or empty one that is there.
    #[tokio::test]
    async fn a_file_that_dropped_work_was_opening_counts_until_it_is_closed() {
        let mut wasi = Wasi::of_a_test();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.mp3");
        // Opening it takes until somebody opens the other side.
        rustix::fs::mkfifoat(rustix::fs::CWD, &path, rustix::fs::Mode::RWXU).unwrap();
        let mut work = wasi.work_of_a_test();
        let opens = tokio::time::timeout(AT_ONCE / 5, work.open_file(&path)).await;
        assert!(opens.is_err());
        drop(work);

        let started = Instant::now();
        thread::spawn(move || {
            thread::sleep(AT_ONCE);
            File::options().write(true).open(path).unwrap();
        });
        let other = NamedTempFile::new().unwrap().into_temp_path();
        wasi.delete_file(&other).await.unwrap();

        assert!(started.elapsed() >= AT_ONCE);
    }

    /// As after a day of recordings that the user stops.
    #[tokio::test]
    async fn the_files_of_dropped_work_are_forgotten_once_they_are_closed() {
        let wasi = Wasi::of_a_test();
        for _ in 0..5 {
            let file = NamedTempFile::new().unwrap();
            let mut work = wasi.work_of_a_test();
            work.open_file(file.path()).await.unwrap();
            drop(work);
            while !wasi.closing().iter().all(OpenedFile::is_closed) {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }

        let remembered = wasi.closing().len();
        assert_eq!(remembered, 1);
    }

    #[tokio::test]
    async fn a_file_that_doesnt_close_holds_up_deleting_once_and_not_for_long() {
        let mut wasi = Wasi::of_a_test();
        let (file, _other_side) = slow_to_close();
        let file = wasi.add_file(file, Path::new("/dead/a.txt")).await;
        HostDescriptor::drop(&mut wasi, file).unwrap();
        let paths = [(); 2].map(|()| NamedTempFile::new().unwrap().into_temp_path());

        let started = Instant::now();
        wasi.delete_file(&paths[0]).await.unwrap();
        assert!(started.elapsed() < SLOW / 2);

        let started = Instant::now();
        wasi.delete_file(&paths[1]).await.unwrap();
        assert!(started.elapsed() < AT_ONCE);
    }

    #[tokio::test]
    async fn the_end_of_an_instance_doesnt_wait_for_its_files() {
        let mut wasi = Wasi::of_a_test();
        let (file, _other_side) = slow_to_close();
        wasi.add_file(file, Path::new("/dead/a.txt")).await;

        let started = Instant::now();
        drop(wasi);
        assert!(started.elapsed() < AT_ONCE);
    }

    #[tokio::test]
    async fn a_file_of_an_instance_that_ended_counts_until_it_is_closed() {
        let mut wasi = Wasi::of_a_test();
        let of_plugin = Arc::clone(&wasi.calls.open);
        let (file, other_side) = slow_to_close();
        wasi.add_file(file, Path::new("/dead/a.txt")).await;
        drop(wasi);

        tokio::time::sleep(AT_ONCE).await;
        assert_eq!(of_plugin.available_permits(), OPEN_OF_ONE_PLUGIN - 1);
        drop(other_side);
        let all = u32::try_from(OPEN_OF_ONE_PLUGIN).unwrap();
        let closed = tokio::time::timeout(SLOW / 2, of_plugin.acquire_many(all));
        assert!(closed.await.is_ok());
    }

    #[tokio::test]
    async fn a_stream_closes_its_file_on_another_thread() {
        let mut wasi = Wasi::of_a_test();
        let (file, _other_side) = slow_to_close();
        let file = wasi.add_file(file, Path::new("/dead/a.txt")).await;
        let again = Resource::new_own(file.rep());
        let stream = wasi.append_via_stream(file).unwrap();
        HostDescriptor::drop(&mut wasi, again).unwrap();

        let started = Instant::now();
        HostOutputStream::drop(&mut wasi.table, stream)
            .await
            .unwrap();
        assert!(started.elapsed() < AT_ONCE);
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
            [r"C:\Users\alice", r"C:\Users", r"C:\"]
        );
        assert_eq!(
            folders_above(r"\\server/music/2026/december"),
            [r"\\server\music\2026", r"\\server\music\", r"\\server"]
        );
        assert_eq!(folders_above(r"\\server\music/a.mp3"), [r"\\server\music\"]);
        // This is why the SDK gives a path with slashes.
        assert!(folders_above(r"C:\Users\alice\music").is_empty());
        assert_eq!(folders_above(r"C:\Users\alice/music"), [r"C:\Users\alice"]);
    }

    #[tokio::test]
    async fn a_folder_that_moves_while_it_is_open_is_still_the_one_that_is_listed() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().canonicalize().unwrap();
        let music = folder.join("music");
        fs::create_dir(&music).unwrap();
        fs::write(music.join("a.mp3"), "").unwrap();
        let mut wasi = Wasi::of_a_test();
        let root = wasi.add(Arc::clone(&wasi.root)).unwrap();
        let path = music.to_str().unwrap()[1..].to_owned();
        let (how, flags) = (OpenFlags::DIRECTORY, DescriptorFlags::READ);
        let opened = wasi.open_at(root, PathFlags::empty(), path, how, flags);
        let opened = opened.await.unwrap();

        fs::rename(&music, folder.join("archive")).unwrap();
        fs::create_dir(&music).unwrap();
        fs::write(music.join("b.mp3"), "").unwrap();

        let entries = wasi.read_directory(opened).await.unwrap();
        let entry = wasi.read_directory_entry(entries).await.unwrap();
        assert_eq!(entry.unwrap().name, "a.mp3");
    }

    #[tokio::test]
    async fn a_file_that_nobody_may_look_at_doesnt_end_the_list_that_it_is_in() {
        use std::os::unix::fs::PermissionsExt;

        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.txt");
        fs::write(&file, "").unwrap();
        let mut wasi = Wasi::of_a_test();
        let path = file.to_str().unwrap()[1..].to_owned();
        let root = |wasi: &mut Wasi| wasi.add(Arc::clone(&wasi.root)).unwrap();
        let set = |mode| fs::set_permissions(folder.path(), fs::Permissions::from_mode(mode));

        set(0o600).unwrap();
        let (hashed, described) = (root(&mut wasi), root(&mut wasi));
        let hash = wasi.metadata_hash_at(hashed, PathFlags::empty(), path.clone());
        let hash = hash.await;
        let file = wasi.stat_at(described, PathFlags::empty(), path).await;
        set(0o700).unwrap();

        assert_eq!(hash.unwrap().lower, 0);
        let err = file.unwrap_err();
        assert!(matches!(err.downcast_ref(), Some(ErrorCode::Access)));
    }

    /// Only Windows uses it.
    #[test]
    fn a_list_by_path_has_the_name_and_the_kind_of_everything() {
        use DescriptorType::{Directory, RegularFile, SymbolicLink};

        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("a.mp3"), "").unwrap();
        fs::create_dir(folder.path().join("é")).unwrap();
        std::os::unix::fs::symlink("é", folder.path().join("link")).unwrap();

        let mut entries = list(folder.path()).unwrap();
        entries.sort_by(|one, other| one.name.cmp(&other.name));
        let entries: Vec<_> = entries.iter().map(|it| (&*it.name, it.type_)).collect();
        let expected = [
            ("a.mp3", RegularFile),
            ("link", SymbolicLink),
            ("é", Directory),
        ];
        assert_eq!(entries, expected);
    }

    #[test]
    fn the_top_of_a_drive_or_share_ends_with_a_backslash() {
        for path in [
            r"\\server\music",
            r"\\server/music",
            r"\\server\music\",
            "//server/music/",
        ] {
            assert_eq!(for_windows(path), r"\\server\music\", "{path}");
        }
        for path in ["C:", "C:/", r"C:\"] {
            assert_eq!(for_windows(path), r"C:\", "{path}");
        }
        for path in [r"\\server\music\2026", r"C:\music", "music"] {
            assert_eq!(for_windows(path), path);
        }
    }
}
