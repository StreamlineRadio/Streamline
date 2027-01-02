//! Compiles the logic of a module in a process of its own.
//!
//! wasmtime has no limit on the memory and the time that this takes, and it can't stop halfway. A
//! hostile module could take all the memory of the computer, and then the app ends with the stream.
//! So the app starts itself once more, as a process that only compiles (ADR 0006). The memory of
//! that process has a limit, and the app ends it when it takes too long or when nobody waits for
//! it any more.
//!
//! The process reads the component from stdin, and writes its code to stdout. The app keeps stdin
//! open until it has the answer. When the app is gone, also after a crash, the system closes it,
//! and that is how the process knows that it has to end.

use std::borrow::Cow;
use std::env;
use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use streamline_core::pool::background_thread_count;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::time::sleep;

use crate::logic::LoadError;
use crate::one_line::one_line;

mod child;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;
#[cfg(windows)]
use windows as system;

pub(crate) use child::MAX_THREADS;

/// What the app starts itself with. It is not for users.
const ARGUMENT: &str = "--compile-plugin";

/// The most code that a module may become. For real logic of 3.5 MB it is 11 MB.
pub(crate) const MAX_CODE_BYTES: usize = 128 << 20;

/// Of what the process says when something goes wrong with it.
const MAX_LAST_WORDS: u64 = 4_000;

const TOO_MUCH_MEMORY: LoadError =
    LoadError::TooComplex(Cow::Borrowed("it takes too much memory to compile"));

/// What compiling a module may take. It is far more than any real module needs: `compile_cost`
/// refuses most of the others before this does.
#[derive(Debug, Clone, Copy)]
pub struct CompileLimits {
    /// For the whole process.
    pub memory_bytes: u64,
    /// From the start of the process until the app has the code. The process has the lowest
    /// priority, so on a busy computer this has to be long.
    pub time: Duration,
    /// At most `MAX_THREADS`, because the estimate has room for that many.
    pub threads: usize,
}

impl Default for CompileLimits {
    fn default() -> Self {
        CompileLimits {
            memory_bytes: 1 << 30,
            time: Duration::from_secs(120),
            threads: background_thread_count().min(MAX_THREADS),
        }
    }
}

/// The program to start for each module that has to be compiled, and what it may take.
#[derive(Debug, Clone)]
pub struct CompileProgram {
    path: PathBuf,
    arguments: Vec<&'static str>,
    limits: CompileLimits,
}

/// Compiles a module and ends the process, when the app started it for that. This comes first in
/// `main`, so such a process opens no window and nothing in the data folder.
pub fn compile_if_asked() {
    if is_asked(env::args_os()) {
        child::run();
    }
}

/// The files and links that the system opens with the app are arguments too, and whoever makes a
/// link could try to add one. So it only counts when it is alone.
fn is_asked(arguments: impl IntoIterator<Item = OsString>) -> bool {
    arguments.into_iter().skip(1).eq([ARGUMENT])
}

impl CompileProgram {
    /// This very program, also when an update has replaced its file since it started.
    pub fn this_app() -> io::Result<Self> {
        let path = if cfg!(target_os = "linux") {
            PathBuf::from("/proc/self/exe")
        } else {
            env::current_exe()?
        };
        Ok(Self::app_at(path))
    }

    /// A program with [`compile_if_asked`] in its `main`.
    pub fn app_at(path: impl Into<PathBuf>) -> Self {
        CompileProgram {
            path: path.into(),
            arguments: vec![ARGUMENT],
            limits: CompileLimits::default(),
        }
    }

    pub fn with_limits(self, limits: CompileLimits) -> Self {
        CompileProgram { limits, ..self }
    }

    pub(crate) fn limits(&self) -> CompileLimits {
        self.limits
    }

    /// Gives the code of a component. There is no process left when this comes back. Dropping the
    /// future ends it too.
    pub(crate) async fn compile(&self, wasm: &[u8]) -> Result<Vec<u8>, LoadError> {
        let broken = |err: io::Error| LoadError::Compile(format!("the compiler failed: {err}"));
        let mut process = self.start().map_err(broken)?;
        let memory = system::MemoryLimit::of(&process, self.limits.memory_bytes).map_err(broken)?;
        let answer = tokio::select! {
            biased;
            answer = self.ask(&mut process, wasm) => answer.unwrap_or_else(|err| Err(broken(err))),
            () = memory.is_exceeded() => Err(TOO_MUCH_MEMORY),
            () = sleep(self.limits.time) => {
                Err(LoadError::TooComplex("it takes too long to compile".into()))
            }
        };
        // It fails when the process has ended by itself.
        let _ = process.kill().await;
        answer
    }

    fn start(&self) -> io::Result<Child> {
        let mut command = Command::new(&self.path);
        command
            .args(&self.arguments)
            // A longer text than fits in the pipe would hold the process up.
            .env("RUST_BACKTRACE", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        system::prepare(&mut command);
        command.spawn()
    }

    async fn ask(
        &self,
        process: &mut Child,
        wasm: &[u8],
    ) -> io::Result<Result<Vec<u8>, LoadError>> {
        let mut stdin = process.stdin.take().expect("it is piped");
        let mut stdout = process.stdout.take().expect("it is piped");
        let mut stderr = process.stderr.take().expect("it is piped");
        // When it stops before it has everything, it can say why below.
        let _ = async {
            stdin
                .write_all(&child::request_header(self.limits, wasm))
                .await?;
            stdin.write_all(wasm).await?;
            stdin.flush().await
        }
        .await;
        let mut answer = Vec::new();
        (&mut stdout)
            .take(child::MAX_ANSWER_BYTES)
            .read_to_end(&mut answer)
            .await?;
        let mut last_words = Vec::new();
        (&mut stderr)
            .take(MAX_LAST_WORDS)
            .read_to_end(&mut last_words)
            .await?;
        drop(stdin);
        let status = process.wait().await?;
        if !status.success() {
            let last_words = one_line(String::from_utf8_lossy(&last_words).trim());
            // What Rust says when the system gives it no more memory, and what wasmtime does.
            if ["memory allocation of", "out of memory"]
                .iter()
                .any(|words| last_words.contains(words))
            {
                return Ok(Err(TOO_MUCH_MEMORY));
            }
            return Err(io::Error::other(format!("{status}: {last_words}")));
        }
        child::read_answer(answer).ok_or_else(|| io::Error::other("it gave no answer"))
    }
}

/// For tests, where the program that runs is not the app.
#[cfg(any(test, feature = "test-hooks"))]
pub mod test_hooks {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use rustls::pki_types::CertificateDer;
    use streamline_plugin_api::ModuleId;

    use super::*;
    use crate::compile_cache::{CodeKey, CompileCache, Saved};
    use crate::runtime::engine;

    /// Puts the code of a module in the cache, for a test that is about something else. The app
    /// compiles with the lowest priority, and next to other tests it can take over its limit. This
    /// does it once for all tests of a process, and those that need the same code wait for it.
    pub fn keep_code(cache: &CompileCache, module: &ModuleId, wasm: &[u8]) {
        static COMPILED: Mutex<BTreeMap<Vec<u8>, Vec<u8>>> = Mutex::new(BTreeMap::new());
        let key = CodeKey::new(&engine(), wasm, CompileLimits::default());
        let compile = || engine().precompile_component(wasm).expect("it compiles");
        let code = {
            let mut compiled = COMPILED.lock().unwrap();
            let code = compiled.entry(wasm.to_vec()).or_insert_with(compile);
            code.clone()
        };
        cache
            .save(module, &key, &Saved::Code(code))
            .expect("the folder can be written");
    }

    /// Compiles with other limits, and waits for it.
    #[cfg(test)]
    pub(crate) fn compile_with(limits: CompileLimits, wasm: &[u8]) -> Result<Vec<u8>, LoadError> {
        block_on(compile_program().with_limits(limits).compile(wasm))
    }

    #[cfg(test)]
    pub(crate) fn block_on<T>(work: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(work)
    }

    /// The name of the test that a test binary needs before it can load any module. All it does is
    /// call [`compile_if_asked`].
    const TEST: &str = "compiles_for_the_other_tests";

    /// This test binary, which runs only that test then.
    pub fn compile_program() -> CompileProgram {
        CompileProgram {
            path: env::current_exe().expect("the system knows which program runs"),
            // The test runner takes all after `--` for names of tests.
            arguments: vec!["--nocapture", "--test-threads=1", "--", TEST, ARGUMENT],
            limits: CompileLimits::default(),
        }
    }

    /// Has every request of a plugin in this process trust the certificates of this authority too.
    pub fn trust(root: CertificateDer<'static>) {
        crate::http::trust(root);
    }

    pub fn compile_if_asked() {
        if env::args_os().any(|argument| argument == ARGUMENT) {
            child::run();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::process::Command;
    use std::time::Instant;

    use super::test_hooks::{block_on, compile_program, compile_with};
    use super::*;
    use crate::greedy_logic;
    use crate::runtime::engine;

    const MINUTES: Duration = Duration::from_secs(600);
    /// Less than it takes to compile the slow component.
    const SOON: Duration = Duration::from_secs(20);

    /// A process with this mark never has an answer.
    pub(crate) const NEVER_READY: &str = "--never-ready";

    /// Compiles in a process of its own, for the tests of this crate that load a module.
    #[test]
    fn compiles_for_the_other_tests() {
        if env::args().any(|argument| argument.ends_with(NEVER_READY)) {
            let _ = io::copy(&mut io::stdin(), &mut io::sink());
            std::process::exit(1);
        }
        test_hooks::compile_if_asked();
    }

    /// The same program, with something in its arguments to find it by.
    fn marked(mark: &str, limits: CompileLimits) -> CompileProgram {
        let mut program = compile_program().with_limits(limits);
        let mark = mark_of(std::process::id(), mark);
        program.arguments.push(mark.leak());
        program
    }

    /// With the id of the process that starts it, because another checkout can run the same tests
    /// at the same time.
    fn mark_of(starter: u32, mark: &str) -> String {
        format!("{starter}{mark}")
    }

    pub(crate) fn slow_and_marked(mark: &str) -> CompileProgram {
        let limits = CompileLimits {
            time: MINUTES,
            ..CompileLimits::default()
        };
        marked(mark, limits)
    }

    pub(crate) fn runs(mark: &str) -> bool {
        running(mark) > 0
    }

    /// How many processes with this mark these tests started and are still there.
    pub(crate) fn running(mark: &str) -> usize {
        running_of(std::process::id(), mark)
    }

    fn running_of(starter: u32, mark: &str) -> usize {
        let mut list = if cfg!(windows) {
            let mut list = Command::new("powershell");
            list.args([
                "-NoProfile",
                "-Command",
                "(Get-CimInstance Win32_Process).CommandLine",
            ]);
            list
        } else {
            let mut list = Command::new("ps");
            list.args(["-Aww", "-o", "args="]);
            list
        };
        let list = list.output().unwrap();
        assert!(list.status.success(), "{list:?}");
        String::from_utf8_lossy(&list.stdout)
            .matches(&format!("{ARGUMENT} {}", mark_of(starter, mark)))
            .count()
    }

    pub(crate) fn wait_until(what: &str, mut is_so: impl FnMut() -> bool) {
        let started = Instant::now();
        while !is_so() {
            assert!(started.elapsed() < SOON, "{what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn only_the_app_can_ask_for_it() {
        let is_asked = |arguments: &[&str]| is_asked(arguments.iter().map(OsString::from));

        assert!(is_asked(&["streamline", "--compile-plugin"]));
        for not_asked in [
            &[][..],
            &["streamline"],
            &["--compile-plugin"],
            &["streamline", "--compile-plugin", "--compile-plugin"],
            &[
                "streamline",
                "streamline://install/com.alice.jingles",
                "--compile-plugin",
            ],
            &["streamline", "--compile-plugin", "song.flac"],
            &["streamline", "--compile-plugin=1"],
        ] {
            assert!(!is_asked(not_asked), "{not_asked:?}");
        }
    }

    /// The program that runs the tests prints more than the code.
    #[test]
    fn the_code_is_what_wasmtime_makes_of_it() {
        let wasm = streamline_test_module::WASM;

        let code = compile_with(CompileLimits::default(), wasm).unwrap();

        assert!(code == engine().precompile_component(wasm).unwrap());
    }

    #[test]
    fn a_component_that_is_wrong_gives_the_reason() {
        let refused = compile_with(CompileLimits::default(), b"no component").unwrap_err();

        assert!(matches!(refused, LoadError::Compile(_)), "{refused}");
        assert!(refused.to_string().contains("magic header"), "{refused}");
    }

    #[test]
    fn a_program_that_gives_no_code_is_an_error() {
        let missing = CompileProgram::app_at("/no/such/program");
        // It prints the names of the tests.
        let lists = CompileProgram {
            arguments: vec!["--list"],
            ..compile_program()
        };
        let fails = CompileProgram {
            arguments: vec!["--no-such-option"],
            ..compile_program()
        };

        for (program, problem) in [
            (missing, ""),
            (lists, "no answer"),
            (fails, "no-such-option"),
        ] {
            let refused = block_on(program.compile(streamline_test_module::WASM)).unwrap_err();

            assert!(matches!(refused, LoadError::Compile(_)), "{refused}");
            assert!(refused.to_string().contains(problem), "{refused}");
        }
    }

    #[test]
    fn a_component_that_takes_too_much_memory_ends_only_its_own_process() {
        // It takes 0.8 GB at most, also when the limit doesn't work.
        let calls = greedy_logic::find("calls with many values");
        let limits = CompileLimits {
            memory_bytes: 200 << 20,
            time: MINUTES,
            ..CompileLimits::default()
        };

        let refused =
            block_on(marked("--memory", limits).compile(&calls.component(500))).unwrap_err();

        assert!(refused.to_string().contains("too much memory"), "{refused}");
        assert!(!runs("--memory"));
    }

    #[test]
    fn a_component_that_takes_too_long_is_stopped() {
        let limits = CompileLimits {
            time: Duration::from_secs(1),
            ..CompileLimits::default()
        };
        let slow = greedy_logic::slow();
        let started = Instant::now();

        let refused = block_on(marked("--too-long", limits).compile(&slow)).unwrap_err();

        assert!(refused.to_string().contains("too long"), "{refused}");
        assert!(started.elapsed() < SOON);
        assert!(!runs("--too-long"));
    }

    #[test]
    fn the_process_ends_when_nobody_waits_for_it_anymore() {
        let slow = greedy_logic::slow();

        block_on(async {
            let program = slow_and_marked("--nobody-waits");
            let compile = program.compile(&slow);
            tokio::time::timeout(Duration::from_secs(1), compile)
                .await
                .unwrap_err();
        });

        wait_until("it still runs", || !runs("--nobody-waits"));
    }

    /// Compiles like the app until the other test ends it, as a crash would.
    #[test]
    #[ignore = "it is the app in the test after this one"]
    fn an_app_that_crashes() {
        let _ = block_on(slow_and_marked("--app-crashes").compile(&greedy_logic::slow()));
    }

    #[test]
    fn the_process_ends_when_the_app_crashes() {
        let mut app = Command::new(env::current_exe().unwrap())
            .args(["an_app_that_crashes", "--ignored"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let app_id = app.id();
        let compiles = || running_of(app_id, "--app-crashes") > 0;
        wait_until("it never started", compiles);
        // By now it compiles.
        std::thread::sleep(Duration::from_secs(1));

        app.kill().unwrap();
        app.wait().unwrap();

        wait_until("it still runs", || !compiles());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_process_is_the_last_in_line_for_the_processor_and_the_first_to_go() {
        use std::fs;

        /// How nice the threads are that compile.
        fn niceness(process: &std::path::Path) -> Vec<String> {
            fs::read_dir(process.join("task"))
                .unwrap()
                // A thread can end in the meantime.
                .filter_map(|task| fs::read_to_string(task.ok()?.path().join("stat")).ok())
                .filter_map(|stat| {
                    let (name, after_the_name) = stat.rsplit_once(')')?;
                    let niceness = after_the_name.split_whitespace().nth(16)?;
                    // Linux cuts the number off.
                    name.contains("module-compiler")
                        .then(|| niceness.to_owned())
                })
                .collect()
        }

        let slow = greedy_logic::slow();
        block_on(async {
            let program = slow_and_marked("--last-in-line");
            let mut process = program.start().unwrap();
            let folder = PathBuf::from(format!("/proc/{}", process.id().unwrap()));
            let read = |name: &str| fs::read_to_string(folder.join(name)).unwrap();
            let look = async {
                while niceness(&folder) != vec!["19"; program.limits.threads] {
                    sleep(Duration::from_millis(50)).await;
                }
                assert_eq!(read("oom_score_adj").trim(), "1000");
                let limits = read("limits");
                let data = limits
                    .lines()
                    .find(|line| line.starts_with("Max data size"));
                assert!(
                    data.unwrap().contains(&(1_u64 << 30).to_string()),
                    "{limits}"
                );
            };

            tokio::select! {
                answer = program.ask(&mut process, &slow) => panic!("{:?}", answer.map(drop)),
                () = look => {}
                () = sleep(SOON) => panic!("{:?}", niceness(&folder)),
            }
        });
    }
}
