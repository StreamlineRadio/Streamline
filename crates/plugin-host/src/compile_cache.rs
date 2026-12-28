//! The code of modules that were compiled before, so that happens once for each version of one.
//!
//! It is machine code, and wasmtime runs what it is given. So only code goes in that a process of
//! this app made, and it only comes out for the same component, the same wasmtime and the same
//! settings, while every byte is still what it was. That is against damage, and against a file
//! that ends up in the wrong place. Someone who can write here as the user could make a file that
//! passes, but can change the app itself just as well (ADR 0006).
//!
//! When a module went over a limit, that is kept in the place of its code. Otherwise it would take
//! the same time and memory at every start of the app.

use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use sha2::{Digest, Sha256};
use streamline_plugin_api::ModuleId;
use tempfile::NamedTempFile;
use wasmtime::Engine;

use crate::compile_process::{CompileLimits, MAX_CODE_BYTES};

/// Hundreds of plugins of the usual size. When there is more, the plugins that were not loaded for
/// the longest time have to be compiled again.
const MAX_BYTES: u64 = 512 << 20;

const SUFFIX: &str = ".code";

/// The start of a file: the hash of all that follows, and then the key.
const HASH_BYTES: usize = 32;
const HEADER_BYTES: usize = 2 * HASH_BYTES;
const MAX_FILE_BYTES: u64 = (HEADER_BYTES + MAX_CODE_BYTES) as u64;

/// Which component it is about, and which wasmtime compiled it with which settings.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CodeKey {
    code: [u8; HASH_BYTES],
    /// Also for which limits and which version of the app, because another one can have room for it.
    refusal: [u8; HASH_BYTES],
}

/// What came of compiling a module.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Saved {
    Code(Vec<u8>),
    /// It went over a limit, with what it says about that.
    Refusal(String),
}

struct KeyHasher(Sha256);

impl Hasher for KeyHasher {
    fn write(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    fn finish(&self) -> u64 {
        unreachable!("only the whole hash is used")
    }
}

impl CodeKey {
    pub fn new(engine: &Engine, wasm: &[u8], limits: CompileLimits) -> Self {
        let mut hasher = KeyHasher(Sha256::new());
        engine.precompile_compatibility_hash().hash(&mut hasher);
        hasher.write(&Sha256::digest(wasm));
        let code = hasher.0.finalize().into();
        let app = concat!("refused by ", env!("CARGO_PKG_VERSION"));
        let refusal = Sha256::new()
            .chain_update(code)
            .chain_update(format!("{app} with {limits:?}"))
            .finalize()
            .into();
        CodeKey { code, refusal }
    }

    fn of(&self, saved: &Saved) -> &[u8; HASH_BYTES] {
        match saved {
            Saved::Code(_) => &self.code,
            Saved::Refusal(_) => &self.refusal,
        }
    }
}

/// A folder with one file for each module, named after its id. All of it can be deleted at any
/// time.
pub struct CompileCache {
    folder: PathBuf,
    max_bytes: u64,
    changing: Mutex<()>,
}

impl CompileCache {
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        CompileCache {
            folder: folder.into(),
            max_bytes: MAX_BYTES,
            changing: Mutex::new(()),
        }
    }

    /// What was saved with this key, when it is still what it was.
    pub(crate) fn read(&self, module: &ModuleId, key: &CodeKey) -> Option<Saved> {
        let mut file = File::options()
            .read(true)
            .write(true)
            .open(self.file_of(module))
            .ok()?;
        let mut found = Vec::new();
        if file.metadata().ok()?.len() <= MAX_FILE_BYTES {
            file.read_to_end(&mut found).ok()?;
        }
        let is_whole = found
            .split_at_checked(HASH_BYTES)
            .is_some_and(|(hash, content)| Sha256::digest(content)[..] == *hash);
        if !is_whole {
            tracing::warn!(%module, "the compiled code of a module is damaged or was changed, so it is made again");
            return None;
        }
        let found_key = found.get(HASH_BYTES..HEADER_BYTES)?;
        let is_refusal = found_key == key.refusal;
        if !is_refusal && found_key != key.code {
            return None;
        }
        // Without this it only seems to be unused for a longer time.
        let _ = file.set_modified(SystemTime::now());
        found.drain(..HEADER_BYTES);
        Some(if is_refusal {
            Saved::Refusal(String::from_utf8_lossy(&found).into_owned())
        } else {
            Saved::Code(found)
        })
    }

    /// Keeps it, in the place of what there was of this module.
    pub(crate) fn save(&self, module: &ModuleId, key: &CodeKey, saved: &Saved) -> io::Result<()> {
        let content = match saved {
            Saved::Code(code) => code,
            Saved::Refusal(problem) => problem.as_bytes(),
        };
        let key = key.of(saved);
        let _changing = self.changing.lock().unwrap_or_else(PoisonError::into_inner);
        fs::create_dir_all(&self.folder)?;
        let file = self.file_of(module);
        self.make_room((HEADER_BYTES + content.len()) as u64, &file)?;
        let hash = Sha256::new()
            .chain_update(key)
            .chain_update(content)
            .finalize();
        // Only the user can read or write it. A crash leaves nothing under the real name.
        let mut temporary = NamedTempFile::new_in(&self.folder)?;
        temporary.write_all(&hash)?;
        temporary.write_all(key)?;
        temporary.write_all(content)?;
        if file.is_dir() {
            remove(&file)?;
        }
        temporary.persist(file)?;
        Ok(())
    }

    /// Deletes the code of the modules that are gone, and what a crash left.
    pub(crate) fn keep_only(&self, is_there: impl Fn(&str) -> bool) -> io::Result<()> {
        let _changing = self.changing.lock().unwrap_or_else(PoisonError::into_inner);
        let entries = match fs::read_dir(&self.folder) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            entries => entries?,
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let module = name.to_str().and_then(|name| name.strip_suffix(SUFFIX));
            if !module.is_some_and(&is_there) {
                remove(&entry.path())?;
            }
        }
        Ok(())
    }

    /// Deletes the code that was not used for the longest time, until this much fits in.
    fn make_room(&self, bytes: u64, replaced: &Path) -> io::Result<()> {
        let mut others = Vec::new();
        for entry in fs::read_dir(&self.folder)? {
            let entry = entry?;
            let metadata = entry.metadata()?;
            if entry.path() != replaced {
                others.push((metadata.modified()?, metadata.len(), entry.path()));
            }
        }
        others.sort();
        let mut total: u64 = bytes + others.iter().map(|(_, bytes, _)| bytes).sum::<u64>();
        for (_, bytes, path) in others {
            if total <= self.max_bytes {
                break;
            }
            remove(&path)?;
            total -= bytes;
        }
        Ok(())
    }

    fn file_of(&self, module: &ModuleId) -> PathBuf {
        self.folder.join(format!("{module}{SUFFIX}"))
    }
}

/// Also a folder, which doesn't belong here.
fn remove(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Duration;

    use tempfile::TempDir;
    use wasmtime::Config;

    use super::*;
    use crate::runtime::engine;

    const CODE: &[u8] = b"machine code";

    struct Test {
        _directory: TempDir,
        cache: CompileCache,
    }

    impl Test {
        fn new() -> Self {
            Self::with_room_for(MAX_BYTES)
        }

        fn with_room_for(max_bytes: u64) -> Self {
            let directory = tempfile::tempdir().unwrap();
            let folder = directory.path().join("cache/compiled");
            Test {
                _directory: directory,
                cache: CompileCache {
                    max_bytes,
                    ..CompileCache::new(folder)
                },
            }
        }

        fn save(&self, module: &str, wasm: &str) {
            let code = Saved::Code(CODE.to_vec());
            self.cache.save(&id(module), &key(wasm), &code).unwrap();
        }

        fn has(&self, module: &str, wasm: &str) -> bool {
            self.cache.read(&id(module), &key(wasm)).is_some()
        }

        fn files(&self) -> Vec<String> {
            let Ok(entries) = fs::read_dir(&self.cache.folder) else {
                return Vec::new();
            };
            let mut names: Vec<_> = entries
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }

        /// As if the code was last used this many days ago.
        fn age(&self, module: &str, days: u64) {
            let file = File::options()
                .write(true)
                .open(self.cache.file_of(&id(module)))
                .unwrap();
            let age = Duration::from_secs(days * 24 * 60 * 60);
            file.set_modified(SystemTime::now() - age).unwrap();
        }
    }

    fn id(module: &str) -> ModuleId {
        module.parse().unwrap()
    }

    fn key(wasm: &str) -> CodeKey {
        CodeKey::new(&engine(), wasm.as_bytes(), CompileLimits::default())
    }

    #[test]
    fn saved_code_comes_back() {
        let test = Test::new();

        assert!(!test.has("com.alice.jingles", "a"));
        test.save("com.alice.jingles", "a");

        let found = test.cache.read(&id("com.alice.jingles"), &key("a"));
        assert_eq!(found, Some(Saved::Code(CODE.to_vec())));
        assert_eq!(test.files(), ["com.alice.jingles.code"]);
    }

    #[test]
    fn code_of_another_component_is_not_given_and_an_update_takes_its_place() {
        let test = Test::new();
        test.save("com.alice.jingles", "a");

        assert!(!test.has("com.alice.jingles", "b"));
        test.save("com.alice.jingles", "b");

        assert!(test.has("com.alice.jingles", "b"));
        assert!(!test.has("com.alice.jingles", "a"));
        assert_eq!(test.files().len(), 1);
    }

    #[test]
    fn code_for_other_settings_or_of_another_wasmtime_has_another_key() {
        let key_with = |change: fn(&mut Config)| {
            let mut config = Config::new();
            config.epoch_interruption(true).consume_fuel(true);
            change(&mut config);
            let engine = Engine::new(&config).unwrap();
            CodeKey::new(&engine, b"a", CompileLimits::default())
        };

        let ours = key_with(|_| {});

        assert_eq!(ours, key("a"));
        assert_ne!(ours.code, key("b").code);
        let without_fuel: fn(&mut Config) = |config| {
            config.consume_fuel(false);
        };
        let without_simd: fn(&mut Config) = |config| {
            config.wasm_simd(false).wasm_relaxed_simd(false);
        };
        let newer: fn(&mut Config) = |config| {
            let version = wasmtime::ModuleVersionStrategy::Custom("52.0.2".to_owned());
            config.module_version(version).unwrap();
        };
        for change in [without_fuel, without_simd, newer] {
            assert_ne!(ours.code, key_with(change).code);
        }
    }

    #[test]
    fn a_refusal_comes_back_for_the_same_limits_until_there_is_code() {
        let test = Test::new();
        let module = id("com.alice.jingles");
        let refusal = Saved::Refusal("it takes too long".to_owned());
        test.cache.save(&module, &key("a"), &refusal).unwrap();
        let more = CompileLimits {
            memory_bytes: 2 << 30,
            ..CompileLimits::default()
        };
        let with_more = CodeKey::new(&engine(), b"a", more);

        assert_eq!(test.cache.read(&module, &key("b")), None);
        assert_eq!(test.cache.read(&module, &with_more), None);
        assert_eq!(test.cache.read(&module, &key("a")), Some(refusal));

        test.save("com.alice.jingles", "a");
        let code = Saved::Code(CODE.to_vec());
        assert_eq!(test.cache.read(&module, &key("a")), Some(code));
    }

    #[test]
    fn code_is_of_use_with_other_limits_too() {
        let test = Test::new();
        test.save("com.alice.jingles", "a");
        let limits = CompileLimits {
            time: Duration::from_secs(1),
            ..CompileLimits::default()
        };

        let key = CodeKey::new(&engine(), b"a", limits);

        assert!(test.cache.read(&id("com.alice.jingles"), &key).is_some());
    }

    /// Whatever happens to the file, the code comes out as it was saved or not at all.
    #[test]
    fn code_that_was_changed_on_disk_is_not_given() {
        let test = Test::new();
        test.save("com.alice.jingles", "a");
        let file = test.cache.file_of(&id("com.alice.jingles"));
        let whole = fs::read(&file).unwrap();
        assert_eq!(whole.len(), HEADER_BYTES + CODE.len());

        for place in 0..whole.len() {
            let mut changed = whole.clone();
            changed[place] ^= 1;
            fs::write(&file, changed).unwrap();
            assert!(!test.has("com.alice.jingles", "a"), "changed at {place}");

            fs::write(&file, &whole[..place]).unwrap();
            assert!(!test.has("com.alice.jingles", "a"), "cut at {place}");
        }
        fs::write(&file, [&whole[..], b"more"].concat()).unwrap();
        assert!(!test.has("com.alice.jingles", "a"));
        fs::write(&file, &whole).unwrap();
        assert!(test.has("com.alice.jingles", "a"));
    }

    #[test]
    fn code_of_one_module_under_the_name_of_another_is_not_given() {
        let test = Test::new();
        test.save("com.alice.jingles", "a");
        test.save("com.bob.wall", "b");
        let [jingles, wall] =
            ["com.alice.jingles", "com.bob.wall"].map(|module| test.cache.file_of(&id(module)));

        fs::copy(jingles, wall).unwrap();

        assert!(!test.has("com.bob.wall", "b"));
    }

    #[test]
    fn a_file_that_is_too_large_is_not_read() {
        let test = Test::new();
        test.save("com.alice.jingles", "a");
        let file = File::options()
            .write(true)
            .open(test.cache.file_of(&id("com.alice.jingles")))
            .unwrap();
        file.set_len(MAX_FILE_BYTES + 1).unwrap();

        assert!(!test.has("com.alice.jingles", "a"));
    }

    #[test]
    fn what_was_not_used_for_the_longest_time_goes_when_the_cache_is_full() {
        let file = (HEADER_BYTES + CODE.len()) as u64;
        let test = Test::with_room_for(3 * file);
        for (module, days) in [("a.old", 3), ("a.older", 4), ("a.oldest", 5)] {
            test.save(module, "a");
            test.age(module, days);
        }

        assert!(test.has("a.oldest", "a"), "this uses it");
        // This takes the place of its own file, so there is room.
        test.save("a.old", "b");
        assert_eq!(test.files().len(), 3);
        test.save("a.new", "a");

        assert_eq!(test.files(), ["a.new.code", "a.old.code", "a.oldest.code"]);
    }

    #[test]
    fn the_code_of_modules_that_are_gone_goes_too() {
        let test = Test::new();
        test.cache.keep_only(|_| true).unwrap();
        for module in ["com.alice.jingles", "com.bob.wall"] {
            test.save(module, "a");
        }
        fs::write(test.cache.folder.join(".tmpAbCdEf"), "half").unwrap();

        test.cache
            .keep_only(|module| module == "com.bob.wall")
            .unwrap();

        assert_eq!(test.files(), ["com.bob.wall.code"]);
        assert!(test.has("com.bob.wall", "a"));
    }

    #[test]
    fn the_folder_can_be_deleted_at_any_time() {
        let test = Test::new();
        test.save("com.alice.jingles", "a");

        fs::remove_dir_all(&test.cache.folder).unwrap();

        assert!(!test.has("com.alice.jingles", "a"));
        test.save("com.alice.jingles", "a");
        assert!(test.has("com.alice.jingles", "a"));
    }

    #[test]
    fn a_folder_in_the_cache_is_not_in_the_way() {
        let test = Test::with_room_for(2 * (HEADER_BYTES + CODE.len()) as u64);
        let make_folder = |name: &str| {
            let folder = test.cache.folder.join(name);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("a.txt"), [0; 100]).unwrap();
        };

        make_folder("com.alice.jingles.code");
        assert!(!test.has("com.alice.jingles", "a"));
        test.save("com.alice.jingles", "a");
        assert!(test.has("com.alice.jingles", "a"));

        make_folder("music");
        test.age("com.alice.jingles", 1);
        test.cache.keep_only(|_| true).unwrap();
        assert_eq!(test.files(), ["com.alice.jingles.code"]);

        // The oldest there is, in a full cache.
        test.save("com.bob.wall", "a");
        fs::remove_file(test.cache.file_of(&id("com.alice.jingles"))).unwrap();
        make_folder("com.alice.jingles.code");
        thread::sleep(Duration::from_millis(20));
        test.save("com.bob.wall", "b");
        test.save("com.carol.clock", "a");
        assert_eq!(test.files(), ["com.bob.wall.code", "com.carol.clock.code"]);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_can_read_or_change_the_code() {
        use std::os::unix::fs::PermissionsExt;

        let test = Test::new();
        test.save("com.alice.jingles", "a");

        let file = fs::metadata(test.cache.file_of(&id("com.alice.jingles"))).unwrap();
        assert_eq!(file.permissions().mode() & 0o777, 0o600);
    }
}
