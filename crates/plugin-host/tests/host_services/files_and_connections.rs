//! Files, folders and connections, with the functions of `std`. Every file is in a temporary folder of
//! its test.

use std::fs;
use std::io::{BufRead, BufReader};
use std::net::{TcpListener, TcpStream};
use std::sync::Weak;

use tokio::net::TcpSocket;
use tokio::task::JoinHandle;

use super::*;

pub type Answer = Result<String, CommandError>;

const INSTANCES: [&str; 2] = ["window-1", "window-2"];

/// What the app gives the modules when it quits.
pub const TIME_TO_QUIT: Duration = Duration::from_secs(2);

pub fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}

/// As the docs say to write a path of Windows, for what looks at its parts.
pub fn with_slashes(path: &Path) -> String {
    let path = text(path);
    let server = if path.starts_with(r"\\") { r"\\" } else { "" };
    server.to_owned() + &path[server.len()..].replace('\\', "/")
}

pub fn ok(answer: &str) -> Answer {
    Ok(answer.to_owned())
}

/// For the tests that only need a module that does what they say. Compiling one takes seconds, so they
/// share it for as long as one of them runs.
pub fn any_module() -> Arc<Rig> {
    static SHARED: Mutex<Weak<Rig>> = Mutex::new(Weak::new());
    let mut shared = SHARED.lock().unwrap();
    shared.upgrade().unwrap_or_else(|| {
        let rig = Arc::new(Rig::headless("com.alice.has-files"));
        *shared = Arc::downgrade(&rig);
        rig
    })
}

/// The call failed with this kind of `std::io::Error`, and the module went on.
#[track_caller]
pub fn assert_fails(answer: Answer, kind: &str) {
    let Err(CommandError::Failed { reason }) = answer else {
        panic!("{answer:?} instead of {kind}");
    };
    assert!(reason.contains(&format!("kind: {kind},")), "{reason}");
}

impl Rig {
    /// Sends a command that takes a while, and goes on.
    pub fn start(&self, instance_id: &str, what: &str, text: &str) -> JoinHandle<Answer> {
        let payload = json!({ "what": what, "text": text });
        let answer = self
            .modules
            .send(instance_id, instance_id, BACKGROUND, "act", &payload);
        self.tasks
            .spawn(async { Ok(answer.await?.as_str().unwrap().to_owned()) })
    }

    pub fn end(&self, answer: JoinHandle<Answer>, limit: Duration) -> Answer {
        let answer = self.tasks.block_on(async { timeout(limit, answer).await });
        answer.expect("it hangs").unwrap()
    }

    /// Another plugin without a window, with the same logic, once it runs.
    pub fn add_headless(&self, module_id: &str) {
        let manifest = manifest(module_id, BACKGROUND, "kind = \"headless\"\n");
        let folder = tempfile::tempdir_in(self.folder.path()).unwrap().keep();
        self.install(&folder, &manifest, BACKGROUND_WASM, &[]);
        self.wait_until_it_runs(module_id);
    }

    /// Whether an instance answers a command that doesn't wait for anything.
    pub fn assert_goes_on(&self, instance_id: &str) {
        let started = Instant::now();
        assert_eq!(self.act_in(instance_id, "count words", "a"), ok("a 1"));
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}

#[test]
fn a_module_reads_writes_renames_and_deletes_files() {
    let rig = any_module();
    let folder = tempfile::tempdir().unwrap();
    let list = folder.path().join("list.txt");
    let new = folder.path().join("new.txt");

    let write = format!("{}\nfirst", text(&new));
    assert_eq!(rig.act("write a file", &write), ok(""));
    assert_eq!(fs::read_to_string(&new).unwrap(), "first");
    let add = format!("{}\n and second", text(&new));
    assert_eq!(rig.act("add to a file", &add), ok(""));
    assert_eq!(rig.act("describe", text(&new)), ok("file 16 true"));

    // The file that was there makes room.
    fs::write(&list, "old").unwrap();
    let rename = format!("{}\n{}", text(&new), text(&list));
    assert_eq!(rig.act("rename a file", &rename), ok(""));
    assert!(!new.exists());
    assert_eq!(rig.act("read a file", text(&list)), ok("first and second"));

    assert_eq!(rig.act("delete a file", text(&list)), ok(""));
    assert!(!list.exists());
}

#[test]
fn a_module_makes_lists_and_deletes_folders() {
    let rig = any_module();
    let folder = tempfile::tempdir().unwrap();
    let jingles = folder.path().join("jingles");
    let deeper = jingles.join("2026/december");

    assert_eq!(rig.act("make a folder", &with_slashes(&deeper)), ok(""));
    fs::write(jingles.join("a.mp3"), "").unwrap();
    fs::write(jingles.join("é.mp3"), "").unwrap();
    fs::write(deeper.join("c.mp3"), "").unwrap();

    let list = rig.act("list a folder", text(&jingles));
    assert_eq!(list, ok("2026/, a.mp3, é.mp3"));
    let with_a_slash = format!("{}/", text(&jingles));
    assert_eq!(rig.act("list a folder", &with_a_slash), list);
    let described = rig.act("describe", text(&jingles)).unwrap();
    assert!(described.starts_with("folder "), "{described}");

    assert_eq!(rig.act("delete a folder", text(&jingles)), ok(""));
    assert!(!jingles.exists());
}

/// Linux takes a path of 4,096 bytes and macOS one of 1,024. A folder can be deeper, because every
/// program can go down it name by name.
#[cfg(unix)]
#[test]
fn a_module_deletes_a_folder_that_is_deeper_than_a_path_can_be_long() {
    let rig = any_module();
    let folder = tempfile::tempdir().unwrap();
    let deep = folder.path().join("deep");
    fs::create_dir(&deep).unwrap();
    fs::write(deep.join("a.txt"), "a").unwrap();
    for _ in 0..25 {
        let above = folder.path().join("above");
        fs::create_dir(&above).unwrap();
        fs::rename(&deep, above.join("a".repeat(200))).unwrap();
        fs::rename(&above, &deep).unwrap();
    }

    assert_eq!(rig.act("delete a folder", text(&deep)), ok(""));
    assert!(!deep.exists());
}

#[test]
fn a_file_that_is_larger_than_a_call_may_hand_over_goes_in_parts() {
    let rig = any_module();
    let folder = tempfile::tempdir().unwrap();
    let recording = folder.path().join("recording.wav");

    let filled = rig.act("fill a file", &format!("{}\n40", text(&recording)));

    assert_eq!(filled, ok("41943040"));
    assert_eq!(fs::metadata(&recording).unwrap().len(), 40 << 20);
}

/// One that works for every user of Windows. The others need a right that not everybody has.
#[cfg(windows)]
pub fn link_to_folder(folder: &Path, link: &Path) {
    let mut command = std::process::Command::new("cmd");
    command.args(["/C", "mklink", "/J"]).args([link, folder]);
    assert!(command.output().unwrap().status.success());
}

#[cfg(unix)]
pub fn link_to_folder(folder: &Path, link: &Path) {
    std::os::unix::fs::symlink(folder, link).unwrap();
}

#[test]
fn a_link_to_another_folder_opens() {
    let rig = any_module();
    let folder = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    fs::write(elsewhere.path().join("a.txt"), "elsewhere").unwrap();
    let link = folder.path().join("music");
    link_to_folder(elsewhere.path(), &link);

    let through_the_link = link.join("a.txt");
    assert_eq!(
        rig.act("read a file", text(&through_the_link)),
        ok("elsewhere")
    );
    assert_eq!(rig.act("list a folder", text(&link)), ok("a.txt"));
    let with_a_slash = format!("{}/", text(&link));
    assert_eq!(rig.act("list a folder", &with_a_slash), ok("a.txt"));
    let new = format!("{}\nnew", text(&link.join("b.txt")));
    assert_eq!(rig.act("write a file", &new), ok(""));
    assert!(elsewhere.path().join("b.txt").exists());

    // What the link points to stays.
    assert_eq!(rig.act("delete a folder", text(folder.path())), ok(""));
    assert!(through_the_link.symlink_metadata().is_err());
    assert!(elsewhere.path().join("a.txt").exists());
}

#[cfg(unix)]
#[test]
fn a_link_to_a_file_opens() {
    let rig = any_module();
    let folder = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let file = elsewhere.path().join("a.txt");
    fs::write(&file, "elsewhere").unwrap();
    let link = folder.path().join("full");
    std::os::unix::fs::symlink(&file, &link).unwrap();
    std::os::unix::fs::symlink("full", folder.path().join("short")).unwrap();

    for link in ["full", "short"] {
        let link = folder.path().join(link);
        assert_eq!(rig.act("read a file", text(&link)), ok("elsewhere"));
        assert_eq!(rig.act("describe", text(&link)), ok("file 9 true"));
        let real = file.canonicalize().unwrap();
        assert_eq!(rig.act("real path", text(&link)), ok(text(&real)));
    }

    // This is about the link itself, as in every program.
    assert_eq!(rig.act("delete a file", text(&link)), ok(""));
    assert!(file.exists());
}

#[cfg(target_os = "linux")]
#[test]
fn a_link_to_another_disk_opens() {
    let rig = any_module();
    let folder = tempfile::tempdir().unwrap();
    let other_disk = tempfile::tempdir_in("/dev/shm").unwrap();
    let link = folder.path().join("disk");
    link_to_folder(other_disk.path(), &link);
    let there = link.join("a.txt");
    let here = folder.path().join("a.txt");

    let write = format!("{}\nfar", text(&there));
    assert_eq!(rig.act("write a file", &write), ok(""));

    assert_eq!(rig.act("read a file", text(&there)), ok("far"));
    let rename = format!("{}\n{}", text(&there), text(&here));
    assert_fails(rig.act("rename a file", &rename), "CrossesDevices");
}

#[cfg(unix)]
#[test]
fn a_link_to_nowhere_and_a_circle_of_links_are_errors() {
    let rig = any_module();
    let folder = tempfile::tempdir().unwrap();
    let link = |name: &str, to: &Path| {
        std::os::unix::fs::symlink(to, folder.path().join(name)).unwrap();
    };
    link("nowhere", &folder.path().join("not-there"));
    link("one", &folder.path().join("two"));
    link("two", &folder.path().join("one"));

    for (name, kind) in [("nowhere", "NotFound"), ("one", "FilesystemLoop")] {
        let path = folder.path().join(name);
        assert_fails(rig.act("read a file", text(&path)), kind);
        assert_fails(rig.act("list a folder", text(&path)), kind);
        assert_fails(rig.act("describe", text(&path)), kind);
        let deeper = path.join("a.txt");
        assert_fails(rig.act("read a file", text(&deeper)), kind);
    }
}

#[test]
fn what_goes_wrong_with_a_file_is_an_error_and_the_module_goes_on() {
    let rig = any_module();
    let folder = tempfile::tempdir().unwrap();
    let missing = folder.path().join("missing");
    let file = folder.path().join("a.txt");
    fs::write(&file, "a").unwrap();

    for path in [&missing, &missing.join("a.txt")] {
        assert_fails(rig.act("read a file", text(path)), "NotFound");
        assert_fails(rig.act("describe", text(path)), "NotFound");
    }
    assert_fails(rig.act("list a folder", text(&missing)), "NotFound");
    assert_fails(rig.act("delete a file", text(&missing)), "NotFound");
    assert_fails(rig.act("list a folder", text(&file)), "NotADirectory");
    let write = format!("{}\na", text(&missing.join("a.txt")));
    assert_fails(rig.act("write a file", &write), "NotFound");

    assert_eq!(rig.act("read a file", text(&file)), ok("a"));
    assert_eq!(rig.log(), [""; 0]);
}

#[cfg(unix)]
#[test]
fn a_file_without_the_rights_is_an_error() {
    use std::os::unix::fs::PermissionsExt;

    let rig = any_module();
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("a.txt");
    fs::write(&file, "a").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();

    assert_fails(rig.act("read a file", text(&file)), "PermissionDenied");
}

/// Its folder can't be listed, and whoever knows the name can open the file.
#[cfg(target_os = "linux")]
#[test]
fn a_file_in_a_folder_that_cant_be_read_opens() {
    use std::os::unix::fs::PermissionsExt;

    let rig = any_module();
    let folder = tempfile::tempdir().unwrap();
    let closed = folder.path().join("closed");
    fs::create_dir(&closed).unwrap();
    let file = closed.join("a.txt");
    fs::write(&file, "a").unwrap();
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o300)).unwrap();

    assert_fails(rig.act("list a folder", text(&closed)), "PermissionDenied");
    assert_eq!(rig.act("read a file", text(&file)), ok("a"));
}

#[cfg(target_os = "linux")]
#[test]
fn a_full_disk_is_an_error() {
    let rig = any_module();

    let written = rig.act("write a file", "/dev/full\nno room");

    // The standard library of a module doesn't ask what went wrong with a write.
    assert_fails(written, "InputOutputError");
    rig.assert_goes_on(&rig.module_id);
}

#[cfg(windows)]
#[test]
fn a_file_that_is_in_use_is_an_error() {
    use std::os::windows::fs::OpenOptionsExt;

    let rig = any_module();
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("a.txt");
    fs::write(&file, "a").unwrap();
    let in_use = File::options().read(true).share_mode(0).open(&file);
    let in_use = in_use.unwrap();

    assert_fails(rig.act("read a file", text(&file)), "PermissionDenied");
    drop(in_use);
    assert_eq!(rig.act("read a file", text(&file)), ok("a"));
}

#[cfg(target_os = "linux")]
#[test]
fn a_name_that_isnt_valid_text_is_left_out_of_a_list() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let rig = any_module();
    let folder = tempfile::tempdir().unwrap();
    for name in [&b"a.mp3"[..], b"b\xff.mp3", b"\xfe", b"c.mp3"] {
        fs::write(folder.path().join(OsStr::from_bytes(name)), "").unwrap();
    }

    let list = rig.act("list a folder", text(folder.path()));

    assert_eq!(list, ok("a.mp3, c.mp3"));
}

#[test]
fn a_path_that_isnt_full_is_an_error_that_the_log_explains() {
    let rig = Rig::headless("com.alice.is-short");

    let mut paths = vec!["list.txt", "./list.txt", "../list.txt", "music/a.mp3"];
    if cfg!(windows) {
        paths.extend([r"C:list.txt", r"\Users\list.txt", "/Users/list.txt"]);
    } else {
        paths.push(r"C:\Users\list.txt");
    }
    for path in paths {
        assert_fails(rig.act("read a file", path), "InvalidInput");
        assert_fails(rig.act("describe", path), "InvalidInput");
        let write = format!("{path}\na");
        assert_fails(rig.act("write a file", &write), "InvalidInput");
    }
    assert_fails(rig.act("list a folder", "."), "InvalidInput");

    let log = rig.log();
    assert_eq!(log.len(), 1, "{log:?}");
    assert!(log[0].contains("a path that isn't full"), "{}", log[0]);
}

/// The other tests use the path that Windows gives for a temporary folder, with a drive and `\`.
#[cfg(windows)]
#[test]
fn a_path_of_windows_can_have_slashes_too() {
    let rig = any_module();
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("a.txt");
    fs::write(&file, "a").unwrap();

    assert_eq!(rig.act("read a file", text(&file)), ok("a"));
    assert_eq!(rig.act("read a file", &with_slashes(&file)), ok("a"));
    let list = rig.act("list a folder", &with_slashes(folder.path()));
    assert_eq!(list, ok("a.txt"));

    // The standard library of a module only finds the folder above a slash.
    let deeper = folder.path().join(r"2026\december");
    assert_fails(rig.act("make a folder", text(&deeper)), "NotFound");
    assert_eq!(rig.act("make a folder", &with_slashes(&deeper)), ok(""));
    assert!(deeper.is_dir());
}

#[cfg(windows)]
#[test]
fn a_module_reaches_every_drive_and_network_folder() {
    use std::process::Command;

    let rig = Rig::headless("com.alice.has-drives");
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("a.txt"), "a").unwrap();

    // A second drive that is plugged in while the module runs.
    let drive = (b'G'..=b'Z')
        .map(|letter| format!("{}:", letter as char))
        .find(|drive| !Path::new(&format!(r"{drive}\")).exists())
        .expect("a drive that isn't there yet");
    let missing = rig.act("read a file", &format!(r"{drive}\a.txt"));
    assert_fails(missing, "NotFound");
    let plugged_in = Command::new("subst")
        .arg(&drive)
        .arg(folder.path())
        .status();
    assert!(plugged_in.unwrap().success());
    let read = [r"\a.txt", "/a.txt"].map(|file| rig.act("read a file", &format!("{drive}{file}")));
    let list = rig.act("list a folder", &format!(r"{drive}\"));
    // Above it is only the name of the drive.
    let next_to_it = rig.act("list the folder of a file", &format!(r"{drive}\a.txt"));
    let unplugged = Command::new("subst").args([&drive, "/D"]).status();
    assert!(unplugged.unwrap().success());
    assert_eq!(read, [ok("a"), ok("a")]);
    assert_eq!([list, next_to_it], [ok("a.txt"), ok("a.txt")]);

    // Every Windows shares its drives with its own administrators, which the tests in CI are.
    let (drive, rest) = text(folder.path()).split_once(':').unwrap();
    let network = format!(r"\\localhost\{drive}${rest}\a.txt");
    if Path::new(&network).exists() {
        assert_eq!(rig.act("read a file", &network), ok("a"));
        let network = with_slashes(Path::new(&network));
        assert!(network.starts_with(r"\\localhost/"), "{network}");
        assert_eq!(rig.act("read a file", &network), ok("a"));
        assert_uses_network_folder(&rig, folder.path(), &format!(r"\\localhost\{drive}$"));
    } else {
        assert!(std::env::var_os("CI").is_none(), "no {network}");
    }
}

/// `share` has the whole drive of the folder, which has only `a.txt` in it.
#[cfg(windows)]
fn assert_uses_network_folder(rig: &Rig, folder: &Path, share: &str) {
    let path = Path::new(&text(folder)[2..]);
    let first_folder = path.iter().nth(1).unwrap().to_str().unwrap();
    let list = |folder: &str| rig.act("list a folder", folder);
    let network = format!("{share}{}", text(path));

    // All answers, because it takes a computer with Windows to see one. The top of the drive has files
    // that nobody may look at, such as `pagefile.sys`.
    let drive = format!(r"{}\", &text(folder)[..2]);
    let drive = (list(&drive), rig.act("describe", &drive));
    let shares = [share.to_owned(), with_slashes(Path::new(share))];
    let shares = shares.map(|share| (list(&share), rig.act("describe", &share)));
    let above_a_file = rig.act("list the folder of a file", &format!(r"{share}\a.txt"));
    let folders = [list(&network), list(&with_slashes(Path::new(&network)))];
    let deeper = format!("{}/2026/december", with_slashes(Path::new(&network)));
    let made = rig.act("make a folder", &deeper);
    let written = rig.act("write a file", &format!("{deeper}/b.txt\nb"));
    let deleted = rig.act("delete a folder", deeper.strip_suffix("/december").unwrap());
    let answers = format!(
        "{drive:?} {shares:?} {above_a_file:?} {folders:?} {made:?} {written:?} {deleted:?}"
    );

    let has_folder = |list: &Answer| {
        let folder = format!("{first_folder}/");
        list.as_ref().is_ok_and(|list| list.contains(&folder))
    };
    for (list, description) in shares.iter().chain([&drive]) {
        assert!(has_folder(list), "{answers}");
        let is_folder = |it: &String| it.starts_with("folder ");
        assert!(description.as_ref().is_ok_and(is_folder), "{answers}");
    }
    assert!(has_folder(&above_a_file), "{answers}");
    assert_eq!(folders, [ok("a.txt"), ok("a.txt")], "{answers}");
    let changed = [made, written, deleted];
    assert_eq!(changed, [ok(""), ok(""), ok("")], "{answers}");
    assert!(folder.join("a.txt").exists());
}

/// Answers every line of whoever connects with the same line.
fn echo_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for client in listener.incoming() {
            let mut client = client.unwrap();
            let mut line = String::new();
            let mut from_client = BufReader::new(client.try_clone().unwrap());
            from_client.read_line(&mut line).unwrap();
            client.write_all(line.as_bytes()).unwrap();
        }
    });
    port.to_string()
}

#[test]
fn a_module_connects_to_a_server() {
    let rig = any_module();
    let port = echo_server();

    for host in ["127.0.0.1", "localhost"] {
        let answer = rig.act("connect", &format!("{host}:{port}"));
        assert_eq!(answer, ok("hello\n"));
    }
}

/// An address that refuses connections for as long as the socket is there. It keeps the port from the
/// servers of other tests, and doesn't listen.
pub fn refuses() -> (TcpSocket, String) {
    let socket = TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let address = socket.local_addr().unwrap().to_string();
    (socket, address)
}

#[test]
fn a_server_that_refuses_is_an_error() {
    let rig = any_module();
    let (_socket, address) = refuses();

    assert_fails(rig.act("connect", &address), "ConnectionRefused");
    assert!(rig.act("connect", "no-such-host.invalid:80").is_err());
    rig.assert_goes_on(&rig.module_id);
}

#[test]
fn a_module_that_waits_or_sleeps_holds_up_nobody() {
    let rig = Rig::windows("com.alice.waits", &INSTANCES);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();

    let waiting = rig.start("window-1", "connect", &address);
    let never_answers = listener.accept().unwrap();
    rig.assert_goes_on("window-2");
    assert!(!waiting.is_finished());
    drop(never_answers);
    // Some systems say that the server is gone, and others give an end without a line.
    let _ = rig.end(waiting, WAIT);

    let sleeping = rig.start("window-1", "sleep", "1500");
    rig.assert_goes_on("window-2");
    assert!(!sleeping.is_finished());
    assert_eq!(rig.end(sleeping, WAIT), ok(""));
}

#[test]
fn an_instance_has_128_mib_of_memory() {
    let rig = Rig::windows("com.alice.has-a-lot", &INSTANCES);

    assert_eq!(
        rig.act_in("window-1", "take memory", "100"),
        ok("104857600")
    );
    assert_eq!(rig.act_in("window-1", "take memory", "130"), CRASHED);

    rig.assert_goes_on("window-2");
}

/// The instances share one thread, so the one that computes also has to give the other its turns. The
/// one that never stops is in a loop without calls.
#[test]
fn a_call_computes_for_10_seconds_at_most() {
    let rig = Rig::windows("com.alice.computes", &INSTANCES);
    let limit = Duration::from_secs(120);

    let started = Instant::now();
    let too_long = rig.start("window-1", "never stop", "");
    let long = rig.start("window-2", "compute", "4000");

    assert_eq!(rig.end(long, limit), ok(""));
    assert_eq!(rig.end(too_long, limit), CRASHED);
    assert!(started.elapsed() >= Duration::from_secs(10));
    let log = rig.log();
    assert!(log[0].contains("it took too long"), "{log:?}");
}

/// Named pipes that nobody writes to, so whoever opens one waits like for a disk that doesn't answer.
#[cfg(unix)]
struct HungFiles(TempDir);

#[cfg(unix)]
impl HungFiles {
    fn new(count: usize) -> Self {
        let files = HungFiles(tempfile::tempdir().unwrap());
        for number in 0..count {
            let made = std::process::Command::new("mkfifo")
                .arg(files.path(number))
                .status();
            assert!(made.unwrap().success());
        }
        files
    }

    fn path(&self, number: usize) -> std::path::PathBuf {
        self.0.path().join(number.to_string())
    }

    /// Waits until somebody opens it, and lets them go on. They can't read it, because a module reads a
    /// file from a place in it, and a pipe has none.
    fn answer(&self, number: usize) {
        File::options().write(true).open(self.path(number)).unwrap();
    }
}

/// How many calls of one plugin run at once.
#[cfg(unix)]
const OF_ONE_PLUGIN: usize = 16;

#[cfg(unix)]
#[test]
fn so_many_file_calls_of_a_plugin_run_at_once_and_the_next_one_waits() {
    let ids: Vec<_> = (0..OF_ONE_PLUGIN + 2)
        .map(|id| format!("window-{id}"))
        .collect();
    let ids: Vec<_> = ids.iter().map(String::as_str).collect();
    let rig = Rig::windows("com.alice.has-slow-disks", &ids);
    let hung = HungFiles::new(OF_ONE_PLUGIN);
    let file = hung.0.path().join("a.txt");
    fs::write(&file, "a").unwrap();
    let [.., one_more, without_files] = ids[..] else {
        unreachable!()
    };

    let last = OF_ONE_PLUGIN - 1;
    let mut waiting: Vec<_> = (0..last)
        .map(|number| rig.start(ids[number], "read a file", text(&hung.path(number))))
        .collect();
    // There is room for one more.
    assert_eq!(rig.act_in(one_more, "read a file", text(&file)), ok("a"));

    waiting.push(rig.start(ids[last], "read a file", text(&hung.path(last))));
    // The one before takes its place in a few steps, so the first tries can come in between.
    let next = loop {
        let next = rig.start(one_more, "read a file", text(&file));
        thread::sleep(Duration::from_millis(500));
        if !next.is_finished() {
            break next;
        }
    };
    rig.assert_goes_on(without_files);
    assert!(!next.is_finished());

    hung.answer(0);
    assert_eq!(rig.end(next, WAIT), ok("a"));
    (1..OF_ONE_PLUGIN).for_each(|number| hung.answer(number));
    for answer in waiting {
        let _ = rig.end(answer, WAIT);
    }
}

/// A call that hangs goes on when its instance is gone, so it still counts then.
#[cfg(unix)]
#[test]
fn a_plugin_with_a_dead_disk_leaves_the_file_calls_of_the_others() {
    const OTHER: &str = "com.alice.other";
    let ids: Vec<_> = (0..OF_ONE_PLUGIN)
        .map(|id| format!("window-{id}"))
        .collect();
    let ids: Vec<_> = ids.iter().map(String::as_str).collect();
    let rig = Rig::windows("com.alice.has-a-dead-disk", &ids);
    rig.add_headless(OTHER);
    // The system has room for 64 of them.
    let hung = HungFiles::new(5 * OF_ONE_PLUGIN);
    let file = hung.0.path().join("a.txt");
    fs::write(&file, "a").unwrap();
    let windows: Vec<_> = ids.iter().map(|id| (*id, "{}")).collect();

    for round in 0..5 {
        for (number, id) in ids.iter().enumerate() {
            let hung = hung.path(round * OF_ONE_PLUGIN + number);
            drop(rig.start(id, "read a file", text(&hung)));
        }
        thread::sleep(Duration::from_millis(200));
        let read = rig.start(OTHER, "read a file", text(&file));
        assert_eq!(rig.end(read, Duration::from_secs(5)), ok("a"));
        rig.follow(&[]);
        rig.follow(&windows);
        ids.iter().for_each(|id| rig.wait_until_it_runs(id));
    }

    let waits = rig.start("window-0", "read a file", text(&file));
    // It is about a file, and a name of a server is looked up in the same way.
    let looks_up = rig.start("window-1", "connect", "localhost:1");
    thread::sleep(Duration::from_millis(500));
    assert!(!waits.is_finished());
    assert!(!looks_up.is_finished());
    let mut log = rig.log();
    log.retain(|line| line.contains("a plugin waits with a file or"));
    assert_eq!(log.len(), 1, "{log:?}");

    hung.answer(0);
    assert_eq!(rig.end(waits, WAIT), ok("a"));
    assert_fails(rig.end(looks_up, WAIT), "ConnectionRefused");
}

#[cfg(unix)]
#[test]
fn quitting_doesnt_wait_for_a_file_that_hangs() {
    let rig = Rig::windows("com.alice.hangs", &INSTANCES);
    let hung = HungFiles::new(1);
    let file = hung.0.path().join("a.txt");
    fs::write(&file, "a").unwrap();
    let kept = rig.act_in(
        "window-2",
        "keep files open",
        &format!("{}\n3", text(&file)),
    );
    assert_eq!(kept, ok("3"));
    let waiting = rig.start("window-1", "read a file", text(&hung.path(0)));
    rig.assert_goes_on("window-2");
    thread::sleep(Duration::from_millis(200));
    assert!(!waiting.is_finished());

    let started = Instant::now();
    rig.lifecycle.shutdown();

    assert!(started.elapsed() < TIME_TO_QUIT);
    assert_eq!(rig.end(waiting, WAIT), CRASHED);
    hung.answer(0);
}

#[test]
fn quitting_doesnt_wait_for_a_server_or_a_sleep() {
    let rig = Rig::windows("com.alice.quits", &INSTANCES);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let waiting = rig.start("window-1", "connect", &address);
    let sleeping = rig.start("window-2", "sleep", "60000");
    let _never_answers = listener.accept().unwrap();

    let started = Instant::now();
    rig.lifecycle.shutdown();

    assert!(started.elapsed() < TIME_TO_QUIT);
    assert_eq!(rig.end(waiting, WAIT), CRASHED);
    assert_eq!(rig.end(sleeping, WAIT), CRASHED);
}

const OPEN_OF_ONE_INSTANCE: usize = 256;

#[test]
fn an_instance_has_so_many_files_and_connections_open_at_most() {
    let rig = Rig::windows("com.alice.keeps-all", &INSTANCES);
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("a.txt");
    fs::write(&file, "a").unwrap();
    let keep = |what: &str, open: &str| {
        let many = 2 * OPEN_OF_ONE_INSTANCE;
        let kept = rig.act_in("window-1", what, &format!("{open}\n{many}"));
        let kept = kept.unwrap();
        let (kept, problem) = kept.split_once(' ').unwrap();
        (kept.parse::<usize>().unwrap(), problem.to_owned())
    };

    // Each time, all of the ones before are closed again.
    for (what, open, expected) in [
        ("keep files open", text(&file), "QuotaExceeded"),
        ("keep ports open", "127.0.0.1:0", "No file descriptors"),
        ("keep files open", text(&file), "QuotaExceeded"),
    ] {
        let (kept, problem) = keep(what, open);
        assert_eq!(kept, OPEN_OF_ONE_INSTANCE);
        assert!(problem.contains(expected), "{problem}");
        let (connections, problem) = keep("keep connections open", "127.0.0.1:1");
        assert_eq!(connections, 0);
        assert!(
            problem.contains("No file descriptors available"),
            "{problem}"
        );
        rig.act_in("window-1", "close everything", "").unwrap();
    }
    let read = rig.act_in("window-2", "read a file", text(&file));
    assert_eq!(read, ok("a"));

    let mut log = rig.log();
    log.retain(|line| line.contains("too many are open already"));
    assert_eq!(log.len(), 1, "{log:?}");
}

/// A connection counts on both sides.
#[test]
fn a_connection_counts_as_an_open_file() {
    let rig = Rig::windows("com.alice.keeps-talking", &INSTANCES);
    for _ in 0..2 {
        let address = rig.act_in("window-1", "listen", "").unwrap();
        // The listener is one too. Only so many can wait for it at once.
        for _ in 0..(OPEN_OF_ONE_INSTANCE - 1) / 51 {
            let calls = rig.start(
                "window-2",
                "keep connections open",
                &format!("{address}\n51"),
            );
            assert_eq!(rig.act_in("window-1", "keep callers", "\n51"), ok("51"));
            assert_eq!(rig.end(calls, WAIT), ok("51"));
        }

        let _one_more = TcpStream::connect(&address).unwrap();
        let kept = rig.act_in("window-1", "keep callers", "\n1").unwrap();
        assert!(kept.contains("No file descriptors available"), "{kept}");

        for id in INSTANCES {
            rig.act_in(id, "close everything", "").unwrap();
        }
    }
}

const OPEN_OF_ONE_PLUGIN: usize = 512;

#[test]
fn a_plugin_has_so_many_files_open_at_most_in_all_its_windows() {
    let ids = ["window-1", "window-2", "window-3"];
    let rig = Rig::windows("com.alice.keeps-more", &ids);
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("a.txt");
    fs::write(&file, "a").unwrap();
    let many = format!("{}\n{OPEN_OF_ONE_INSTANCE}", text(&file));

    for id in &ids[..OPEN_OF_ONE_PLUGIN / OPEN_OF_ONE_INSTANCE] {
        let kept = rig.act_in(id, "keep files open", &many);
        assert_eq!(kept, ok(&OPEN_OF_ONE_INSTANCE.to_string()));
    }
    let kept = rig.act_in("window-3", "keep files open", &many).unwrap();
    assert!(kept.starts_with("0 "), "{kept}");

    // The end of an instance closes its files.
    rig.follow(&[("window-3", "{}")]);
    wait_until("they closed", || {
        rig.act_in("window-3", "close everything", "").unwrap();
        rig.act_in("window-3", "keep files open", &many) == ok(&OPEN_OF_ONE_INSTANCE.to_string())
    });
}

#[test]
fn all_plugins_together_have_so_many_files_open_at_most() {
    const OF_ALL: usize = 1_024;
    let ids = ["one", "two", "three", "four", "five"].map(|id| format!("com.alice.keeps-{id}"));
    let rig = Rig::headless(&ids[0]);
    ids[1..].iter().for_each(|id| rig.add_headless(id));
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("a.txt");
    fs::write(&file, "a").unwrap();
    let many = format!("{}\n{OPEN_OF_ONE_INSTANCE}", text(&file));

    let (full, [one_more]) = ids.split_at(OF_ALL / OPEN_OF_ONE_INSTANCE) else {
        unreachable!()
    };
    for id in full {
        let kept = rig.act_in(id, "keep files open", &many);
        assert_eq!(kept, ok(&OPEN_OF_ONE_INSTANCE.to_string()));
    }
    let kept = rig.act_in(one_more, "keep files open", &many).unwrap();
    assert!(kept.starts_with("0 "), "{kept}");

    rig.act_in(&full[0], "close everything", "").unwrap();
    wait_until("they closed", || {
        rig.act_in(one_more, "read a file", text(&file)) == ok("a")
    });
}
