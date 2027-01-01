//! The folders that a module can ask for, `streamline:host/folders`: those of the user, and the one that
//! each module has for itself.
//!
//! The own folder has the id of the module as its name, and is made when the module asks for it, or when
//! the user opens it from the list of plugins. It goes when the user removes a plugin with what it
//! stored. The database says so in the same step as the
//! removal. So when the folder can't be deleted yet, or the app crashes before that, the next start of
//! the app does it.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf, absolute};
use std::sync::{Arc, Mutex, PoisonError};

use streamline_db::{Connection, Error, Writer, settings};
use streamline_plugin_api::ModuleId;
use wasmtime::component::Linker;

use crate::files::remove_file;
use crate::logic::InstanceState;
use crate::unpack_cache::retry_while;
use crate::wasi::Wasi;

const FOLDERS: &str = "streamline:host/folders@1.0.0";

/// In the `settings` table, with the id of a removed plugin after it: its own folder has to go.
const KEY_PREFIX: &str = "moduleFolderToDelete.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserFolder {
    Home,
    Music,
    Documents,
    Downloads,
}

impl UserFolder {
    /// What the system says that it is, also when the folder isn't there. On Linux this reads a file.
    fn of_the_system(self) -> Option<PathBuf> {
        match self {
            UserFolder::Home => dirs::home_dir(),
            UserFolder::Music => dirs::audio_dir(),
            UserFolder::Documents => dirs::document_dir(),
            UserFolder::Downloads => dirs::download_dir(),
        }
    }
}

type Find = dyn Fn(UserFolder) -> Option<PathBuf> + Send + Sync;

/// Where the folders are. Every function of this one can wait for a disk.
pub struct Folders {
    /// Has the own folder of every module.
    own_folders: PathBuf,
    making: Mutex<()>,
    find: Box<Find>,
}

impl Default for Folders {
    /// For a module that is only looked at and never runs.
    fn default() -> Self {
        Folders::new(PathBuf::new(), |_| None)
    }
}

impl Folders {
    /// With the folders of the user as the system has them. `own_folders` is only for those of modules.
    pub fn of_the_system(own_folders: PathBuf) -> Self {
        Self::new(own_folders, UserFolder::of_the_system)
    }

    /// `find` can wait for a disk, and doesn't have to look whether the folder is there.
    pub fn new(
        own_folders: PathBuf,
        find: impl Fn(UserFolder) -> Option<PathBuf> + Send + Sync + 'static,
    ) -> Self {
        Folders {
            // A module only takes a full path, and `STREAMLINE_DATA_DIR` can be another one.
            own_folders: absolute(&own_folders).unwrap_or(own_folders),
            making: Mutex::default(),
            find: Box::new(find),
        }
    }

    fn of_the_user(&self, folder: UserFolder) -> Option<PathBuf> {
        let path = (self.find)(folder)?;
        let is_there = match fs::metadata(&path) {
            Ok(found) => found.is_dir(),
            // One without the rights gives the module an error that says so.
            Err(err) => !matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory),
        };
        (path.is_absolute() && is_there).then_some(path)
    }

    /// An id has no `/`, `\` or `..` in it, and no two ids are the same name on any system.
    pub(crate) fn own(&self, module: &ModuleId) -> PathBuf {
        self.own_folders.join(module.as_str())
    }

    /// Makes the own folder when it isn't there. A link in its place goes, and what that points to stays: it
    /// can be anywhere, such as in the folder of another module.
    pub(crate) fn make_own(&self, module: &ModuleId) -> io::Result<()> {
        let folder = self.own(module);
        // Another window may replace the link at the same time, and use the folder right after.
        let _one_at_a_time = self.making.lock().unwrap_or_else(PoisonError::into_inner);
        if folder.is_symlink() {
            let pointed_to = fs::read_link(&folder).unwrap_or_default();
            remove_file(folder.clone())?;
            tracing::warn!(%module, ?folder, ?pointed_to, "a link in the place of the folder of a module was deleted, because that folder can't be somewhere else");
        }
        fs::create_dir_all(folder)
    }

    /// Deletes the own folder of a plugin that is in [`to_delete`], and forgets that it has to go.
    pub(crate) fn delete_own(&self, module: &ModuleId, writer: &Writer) -> Result<(), DeleteError> {
        let folder = self.own(module);
        // Its last file closes a moment after it stopped, and until then Windows keeps the folder.
        retry_while(|_| true, || delete(&folder))
            .map_err(|source| DeleteError::Folder { folder, source })?;
        let key = key(module.as_str());
        let forgotten = writer.write(move |conn| settings::remove(conn, &key))?;
        forgotten
            .blocking_recv()
            .map_err(|_| Error::WriterStopped)??;
        Ok(())
    }
}

/// Why there is no own folder to show to the user.
#[derive(Debug, thiserror::Error)]
pub enum OwnFolderError {
    #[error("there is no such plugin")]
    NotInstalled,
    #[error("its folder can't be made: {0}")]
    Make(#[from] io::Error),
}

/// Why the own folder of a removed plugin is still there, or still has to go as far as the database
/// knows.
#[derive(Debug, thiserror::Error)]
pub(crate) enum DeleteError {
    #[error("the folder {} of the plugin that was removed can't be deleted: {source}", folder.display())]
    Folder { folder: PathBuf, source: io::Error },
    #[error("the database failed: {0}")]
    Database(#[from] Error),
}

fn key(module_id: &str) -> String {
    format!("{KEY_PREFIX}{module_id}")
}

/// The plugins that were removed with what they stored, and whose own folder still has to go.
pub(crate) fn to_delete(conn: &Connection) -> Result<Vec<ModuleId>, Error> {
    let rows = settings::list_with_prefix(conn, KEY_PREFIX)?;
    let ids = rows.iter().map(|(key, _)| key[KEY_PREFIX.len()..].parse());
    Ok(ids.flatten().collect())
}

/// Puts a plugin in [`to_delete`]. For the thread that writes.
pub(crate) fn delete_later(conn: &Connection, module_id: &str) -> Result<(), Error> {
    settings::set(conn, &key(module_id), "")
}

/// Deletes a folder with all that is in it, and of a link only the link itself.
fn delete(folder: &Path) -> io::Result<()> {
    match fs::remove_dir_all(folder) {
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotADirectory => fs::remove_file(folder),
        done => done,
    }
}

pub(crate) fn link(
    linker: &mut Linker<InstanceState>,
    folders: Arc<Folders>,
) -> wasmtime::Result<()> {
    let mut linker = linker.instance(FOLDERS)?;
    let of_the_user = [
        ("home", UserFolder::Home),
        ("music", UserFolder::Music),
        ("documents", UserFolder::Documents),
        ("downloads", UserFolder::Downloads),
    ];
    for (name, folder) in of_the_user {
        let folders = Arc::clone(&folders);
        linker.func_wrap_async(name, move |mut store, ()| {
            let folders = Arc::clone(&folders);
            Box::new(async move {
                let wasi = &mut store.data_mut().wasi;
                let found = wasi.calls.run(move || folders.of_the_user(folder)).await;
                Ok((found.and_then(|path| wasi.text_of(path)),))
            })
        })?;
    }
    linker.func_wrap_async("own", move |mut store, ()| {
        let folders = Arc::clone(&folders);
        Box::new(async move {
            let module = store.data().module().clone();
            let own = folders.own(&module);
            let wasi = &mut store.data_mut().wasi;
            let made = wasi.calls.run(move || folders.make_own(&module)).await;
            if let Err(err) = made {
                wasi.warn_once_because("can't make the folder of a module", err);
            }
            Ok((wasi.text_of(own),))
        })
    })
}

impl Wasi {
    fn text_of(&self, path: PathBuf) -> Option<String> {
        let text = path.into_os_string().into_string();
        text.inspect_err(|path| {
            let warning = "a module can't get a folder, because its path isn't valid text";
            self.warn_once_because(warning, path.display());
        })
        .ok()
    }
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::process::Command;

    use super::*;

    const NAMES: [(UserFolder, &str); 4] = [
        (UserFolder::Home, "home"),
        (UserFolder::Music, "music"),
        (UserFolder::Documents, "documents"),
        (UserFolder::Downloads, "downloads"),
    ];

    /// Prints the folders of the user that the variables of this process are about. The tests below run
    /// it in a process of its own, so nobody looks for the folders of who runs them.
    #[test]
    fn prints_the_folders_for_the_other_tests() {
        if env::var_os("PRINT_FOLDERS").is_none() {
            return;
        }
        let folders = Folders::of_the_system("streamline".into());
        for (folder, name) in NAMES {
            println!("{name}={:?}", folders.of_the_user(folder));
        }
        println!("own={:?}", folders.own_folders);
    }

    fn folders_of(home: &Path) -> String {
        let printed = Command::new(env::current_exe().unwrap())
            .args(["--exact", "--nocapture"])
            .arg("folders::tests::prints_the_folders_for_the_other_tests")
            .env("PRINT_FOLDERS", "yes")
            .env("HOME", home)
            .env_remove("XDG_CONFIG_HOME")
            .current_dir(home)
            .output()
            .unwrap();
        assert!(printed.status.success(), "{printed:?}");
        String::from_utf8(printed.stdout).unwrap()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_folders_of_the_user_are_the_ones_that_the_desktop_has() {
        let home = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let home_folder = format!("home=Some({:?})", home.path());
        let none = ["music=None", "documents=None", "downloads=None"];

        // Without a desktop.
        let printed = folders_of(home.path());
        assert!(printed.contains(&home_folder), "{printed}");
        assert!(none.iter().all(|it| printed.contains(it)), "{printed}");

        fs::create_dir(home.path().join(".config")).unwrap();
        let config = format!(
            "XDG_MUSIC_DIR=\"{}\"\nXDG_DOCUMENTS_DIR=\"$HOME/Documenten\"\n\
             XDG_DOWNLOAD_DIR=\"$HOME/\"\n",
            elsewhere.path().display()
        );
        fs::write(home.path().join(".config/user-dirs.dirs"), config).unwrap();
        // The documents aren't there yet, and the user turned the downloads off.
        let printed = folders_of(home.path());
        let music = format!("music=Some({:?})", elsewhere.path());
        assert!(printed.contains(&music), "{printed}");
        assert!(none[1..].iter().all(|it| printed.contains(it)), "{printed}");

        let documents = home.path().join("Documenten");
        fs::create_dir(&documents).unwrap();
        let printed = folders_of(home.path());
        let documents = format!("documents=Some({documents:?})");
        assert!(printed.contains(&documents), "{printed}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_folders_of_the_user_are_in_their_home_folder() {
        let home = tempfile::tempdir().unwrap();
        let folders = ["music", "documents", "downloads"];

        let printed = folders_of(home.path());
        for name in folders {
            assert!(printed.contains(&format!("{name}=None")), "{printed}");
        }

        for (name, folder) in folders.into_iter().zip(["Music", "Documents", "Downloads"]) {
            let folder = home.path().join(folder);
            fs::create_dir(&folder).unwrap();
            let printed = folders_of(home.path());
            assert!(
                printed.contains(&format!("{name}=Some({folder:?})")),
                "{printed}"
            );
        }
    }

    /// No variable changes what Windows says, so this only compares the names of the real folders.
    #[cfg(windows)]
    #[test]
    fn the_folders_of_the_user_are_the_ones_that_windows_has() {
        let ask = "'UserProfile', 'MyMusic', 'MyDocuments' | \
                   ForEach-Object { [Environment]::GetFolderPath($_) + '|' }";
        let answer = Command::new("powershell")
            .args(["-NoProfile", "-Command", ask])
            .output()
            .unwrap();
        let answer = String::from_utf8(answer.stdout).unwrap();
        let known: Vec<_> = answer.split('|').map(str::trim).collect();

        let folders = Folders::of_the_system(PathBuf::new());
        for ((folder, name), known) in NAMES.into_iter().zip(known).take(3) {
            // It is empty when there is no such folder.
            let known = Some(PathBuf::from(known)).filter(|path| path.is_absolute());
            assert_eq!(folders.of_the_user(folder), known, "{name}: {answer}");
        }
        let downloads = folders.of_the_user(UserFolder::Downloads);
        assert!(downloads.is_none_or(|folder| folder.is_absolute()));
    }

    /// `STREAMLINE_DATA_DIR` can be one that isn't full, and a module can't open that.
    #[cfg(unix)]
    #[test]
    fn the_own_folders_always_have_a_full_path() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().canonicalize().unwrap();

        let printed = folders_of(&folder);

        let own_folders = format!("own={:?}", folder.join("streamline"));
        assert!(printed.contains(&own_folders), "{printed}");
    }

    #[cfg(unix)]
    #[test]
    fn windows_that_replace_a_link_at_once_keep_what_the_others_store() {
        use std::os::unix::fs::symlink;
        use std::sync::Barrier;
        use std::thread;

        let folder = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        fs::write(elsewhere.path().join("a.txt"), "").unwrap();
        let folders = Folders::new(folder.path().to_owned(), |_| None);
        for round in 0..200 {
            let module = format!("com.alice.round-{round}").parse().unwrap();
            let own = folders.own(&module);
            symlink(elsewhere.path(), &own).unwrap();
            let start = Barrier::new(4);

            thread::scope(|scope| {
                for window in ["1", "2", "3", "4"] {
                    let (folders, module, own, start) = (&folders, &module, &own, &start);
                    scope.spawn(move || {
                        start.wait();
                        folders.make_own(module).unwrap();
                        fs::write(own.join(window), "").unwrap();
                    });
                }
            });

            assert_eq!(fs::read_dir(&own).unwrap().count(), 4, "round {round}");
        }
        assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 1);
    }

    #[test]
    fn what_isnt_a_folder_and_what_isnt_full_is_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.txt");
        fs::write(&file, "").unwrap();

        for path in [
            file.clone(),
            file.join("deeper"),
            PathBuf::from("."),
            PathBuf::new(),
        ] {
            let folders = Folders::new(PathBuf::new(), move |_| Some(path.clone()));
            assert_eq!(folders.of_the_user(UserFolder::Music), None);
        }
    }

    /// It is on a disk, as far as anyone knows, and the module hears from the system why it can't use it.
    #[cfg(unix)]
    #[test]
    fn a_folder_without_the_rights_is_still_a_folder() {
        use std::os::unix::fs::PermissionsExt;

        let folder = tempfile::tempdir().unwrap();
        let closed = folder.path().join("closed");
        let music = closed.join("Music");
        fs::create_dir_all(&music).unwrap();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();

        let found = music.clone();
        let folders = Folders::new(PathBuf::new(), move |_| Some(found.clone()));
        assert_eq!(folders.of_the_user(UserFolder::Music), Some(music));

        fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).unwrap();
    }
}
