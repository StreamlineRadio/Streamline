//! The folders of the user and of a plugin itself. The home folder is one in the folder of the test, and
//! no test looks for that of whoever runs it.

use std::fs;
use std::path::PathBuf;
use std::sync::mpsc;

use streamline_plugin_host::{Installer, PluginSource, UserFolder};

use super::files_and_connections::{link_to_folder, ok, text, with_slashes};
use super::*;

/// The folder that has the own folder of every plugin.
const OWN_FOLDERS: &str = "plugin-data";

/// A user with music and documents, whose downloads are gone.
pub fn of_alice(folder: &Path) -> Folders {
    let home = folder.join("alice");
    for name in ["Music", "Documents"] {
        fs::create_dir_all(home.join(name)).unwrap();
    }
    Folders::new(folder.join(OWN_FOLDERS), move |wanted| {
        Some(match wanted {
            UserFolder::Home => home.clone(),
            UserFolder::Music => home.join("Music"),
            UserFolder::Documents => home.join("Documents"),
            UserFolder::Downloads => home.join("Downloads"),
        })
    })
}

impl Rig {
    /// The module without a window, once it runs, in an app with these folders.
    fn with_folders(module_id: &str, folders: impl FnOnce(&Path) -> Folders) -> Self {
        let rig = Self::without_plugins(module_id, "en", folders);
        rig.add_headless(module_id);
        rig
    }

    fn installer(&self) -> Installer {
        let folder = self.folder.path();
        Installer::new(
            Arc::clone(&self.lifecycle),
            Arc::new(UnpackCache::new(folder.join("cache"))),
            streamline_db::open(&folder.join("streamline.db")).unwrap(),
            folder.join("plugins"),
        )
    }

    /// As when the user opens the file of a plugin.
    pub fn open_package(&self, manifest: &str, logic: &[u8], more: &[(&str, &str)]) {
        let packed = package(self.folder.path(), manifest, logic, more);
        test_hooks::keep_code(&self.compile_cache, &packed.id, logic);
        let package = Package::read(&packed.path).unwrap();
        let installed = self.installer().install(&package, PluginSource::File);
        installed.unwrap();
    }

    fn own_folder(&self, module_id: &str) -> PathBuf {
        self.folder.path().join(OWN_FOLDERS).join(module_id)
    }
}

#[test]
fn a_module_finds_the_folders_of_the_user() {
    let rig = Rig::with_folders("com.alice.finds-folders", of_alice);
    let home = rig.folder.path().join("alice");

    for (asked, folder) in [
        ("home", home.clone()),
        ("music", home.join("Music")),
        ("documents", home.join("Documents")),
    ] {
        let found = rig.act("folder of the user", asked);
        assert_eq!(found, ok(&with_slashes(&folder)), "{asked}");
    }
    // The system names it, and it isn't there.
    assert_eq!(rig.act("folder of the user", "downloads"), ok("nothing"));

    fs::create_dir(home.join("Downloads")).unwrap();
    let downloads = rig.act("folder of the user", "downloads").unwrap();
    let write = format!("{downloads}/a.txt\nfound");
    assert_eq!(rig.act("write a file", &write), ok(""));
    let written = fs::read_to_string(home.join("Downloads").join("a.txt"));
    assert_eq!(written.unwrap(), "found");
    assert_eq!(rig.log(), [""; 0]);
}

#[test]
fn a_folder_that_the_system_doesnt_have_is_nothing() {
    let rig = Rig::with_folders("com.alice.has-no-folders", no_folders);

    for asked in ["home", "music", "documents", "downloads"] {
        assert_eq!(rig.act("folder of the user", asked), ok("nothing"));
    }
}

#[test]
fn a_module_makes_folders_in_the_ones_that_it_finds() {
    let rig = Rig::with_folders("com.alice.makes-folders", of_alice);
    let documents = rig.act("folder of the user", "documents").unwrap();
    let own = rig.act("own folder", "").unwrap();

    for folder in [documents, own] {
        let deeper = format!("{folder}/lists/2026");
        assert_eq!(rig.act("make a folder", &deeper), ok(""));
        assert!(Path::new(&deeper).is_dir());
    }

    // As the user types it, with the slashes of their system.
    let typed = rig
        .folder
        .path()
        .join("typed")
        .join("2026")
        .join("december");
    assert_eq!(rig.act("make a typed folder", text(&typed)), ok(""));
    fs::write(typed.join("a.txt"), "").unwrap();
    let next_to_it = rig.act("list the folder of a file", text(&typed.join("b.txt")));
    assert_eq!(next_to_it, ok("a.txt"));
}

#[test]
fn a_module_has_one_folder_of_its_own_for_all_its_windows() {
    let module_id = "com.alice.has-a-folder";
    let windows = ["window-1", "window-2"];
    let rig = Rig::windows(module_id, &windows);
    let folder = rig.own_folder(module_id);
    assert!(!folder.exists(), "nobody asked for it");

    let write = |window| rig.start(window, "write in its own folder", &format!("{window}\na"));
    for writing in windows.map(write) {
        assert_eq!(rig.end(writing, WAIT), ok(""));
    }

    for window in windows {
        assert_eq!(
            rig.act_in(window, "own folder", ""),
            ok(&with_slashes(&folder))
        );
        assert!(folder.join(window).exists());
    }
    rig.add_headless("com.alice.has-a-folder-too");
    let other = rig.act_in("com.alice.has-a-folder-too", "own folder", "");
    assert_eq!(other, ok(&format!("{}-too", with_slashes(&folder))));
    assert_eq!(rig.log(), [""; 0]);
}

/// It would be anywhere then, such as in the folder of another plugin.
#[test]
fn a_link_in_the_place_of_the_own_folder_is_replaced_and_not_followed() {
    let module_id = "com.alice.has-a-link";
    let rig = Rig::with_folders(module_id, of_alice);
    let documents = rig.folder.path().join("alice").join("Documents");
    fs::write(documents.join("a.txt"), "of the user").unwrap();
    let own = rig.own_folder(module_id);
    fs::create_dir(own.parent().unwrap()).unwrap();
    link_to_folder(&documents, &own);

    let write = rig.act("write in its own folder", "a.txt\nof the module");

    assert_eq!(write, ok(""));
    assert!(own.symlink_metadata().unwrap().is_dir());
    assert_eq!(
        fs::read_to_string(own.join("a.txt")).unwrap(),
        "of the module"
    );
    let theirs = fs::read_to_string(documents.join("a.txt"));
    assert_eq!(theirs.unwrap(), "of the user");

    let log = rig.log();
    assert_eq!(log.len(), 1, "{log:?}");
    assert!(log[0].contains("a link in the place"), "{}", log[0]);
    for path in [&own, &documents] {
        // Windows gives the path in a link with `\\?\` before it.
        let path = format!("{path:?}");
        assert!(log[0].contains(path.trim_matches('"')), "{}", log[0]);
    }
}

#[test]
fn an_own_folder_that_cant_be_made_is_an_error_that_the_log_explains() {
    let module_id = "com.alice.has-no-room";
    let rig = Rig::with_folders(module_id, no_folders);
    fs::write(rig.folder.path().join(OWN_FOLDERS), "in the way").unwrap();

    for _ in 0..2 {
        let own = rig.act("own folder", "");
        assert_eq!(own, ok(&with_slashes(&rig.own_folder(module_id))));
        assert!(rig.act("write in its own folder", "a.txt\na").is_err());
    }

    let log = rig.log();
    assert_eq!(log.len(), 1, "{log:?}");
    assert!(log[0].contains("can't make the folder"), "{}", log[0]);
    assert!(log[0].contains("reason="), "{}", log[0]);
}

#[cfg(target_os = "linux")]
#[test]
fn a_folder_whose_name_isnt_valid_text_is_nothing_and_no_panic() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    use super::files_and_connections::assert_fails;

    let module_id = "com.alice.has-odd-names";
    let rig = Rig::with_folders(module_id, |folder| {
        let odd = folder.join(OsStr::from_bytes(b"music\xff"));
        fs::create_dir(&odd).unwrap();
        Folders::new(odd.clone(), move |_| Some(odd.clone()))
    });

    assert_eq!(rig.act("folder of the user", "music"), ok("nothing"));
    assert_eq!(rig.act("own folder", ""), ok(""));
    assert_fails(
        rig.act("write in its own folder", "a.txt\na"),
        "InvalidInput",
    );

    let log = rig.log();
    assert!(log[0].contains("isn't valid text"), "{}", log[0]);
}

/// The home folder can be on a server that doesn't answer.
#[test]
fn a_folder_that_takes_long_to_find_holds_up_only_who_asks() {
    let (answer, answers) = mpsc::channel::<()>();
    let answers = Mutex::new(answers);
    let module_id = "com.alice.waits-for-a-folder";
    let rig = Rig::with_folders(module_id, move |folder| {
        Folders::new(folder.join(OWN_FOLDERS), move |_| {
            let _ = answers.lock().unwrap().recv();
            None
        })
    });
    rig.add_headless("com.alice.doesnt-wait");

    let waiting = rig.start(module_id, "folder of the user", "music");
    rig.assert_goes_on("com.alice.doesnt-wait");
    assert!(!waiting.is_finished());

    drop(answer);
    assert_eq!(rig.end(waiting, WAIT), ok("nothing"));
}

#[test]
fn an_update_and_a_removal_can_come_while_a_module_writes_in_its_folder() {
    let module_id = "com.alice.keeps-writing";
    let rig = Rig::without_plugins(module_id, "en", no_folders);
    let version = |version: &str| {
        let manifest = manifest(module_id, BACKGROUND, "kind = \"headless\"\n");
        manifest.replace("1.0.0", version)
    };
    let own = rig.own_folder(module_id);
    let write_a_lot = |large: &str| {
        let first = rig.act("write in its own folder", "a.txt\nkept");
        assert_eq!(first, ok(""));
        let keep_open = format!("{}\n3", with_slashes(&own.join("a.txt")));
        assert_eq!(rig.act("keep files open", &keep_open), ok("3"));
        let large = own.join(large);
        let fill = format!("{}\n1000", with_slashes(&large));
        let writing = rig.start(module_id, "fill a file", &fill);
        wait_until("it writes", || large.exists());
        writing
    };

    rig.open_package(&version("1.0.0"), BACKGROUND_WASM, &[]);
    rig.wait_until_it_runs(module_id);
    let writing = write_a_lot("large");
    rig.open_package(&version("1.1.0"), BACKGROUND_WASM, &[]);
    assert_eq!(rig.end(writing, WAIT), CRASHED);
    let a_file = with_slashes(&own.join("a.txt"));
    assert_eq!(rig.act("read a file", &a_file), ok("kept"));

    let writing = write_a_lot("large too");
    rig.installer().remove(module_id, false).unwrap();
    assert_eq!(rig.end(writing, WAIT), CRASHED);
    assert!(!own.exists());
}
