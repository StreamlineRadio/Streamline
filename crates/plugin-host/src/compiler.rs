//! The two threads that get the code of modules, both at the lowest priority.
//!
//! One takes the code from the cache and connects modules to the host. The other waits for the
//! process that compiles, one module at a time. So a module that takes long to compile only keeps
//! the ones waiting that have to be compiled too.

use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::thread;

use streamline_core::priority::lower_to_lowest;
use streamline_plugin_api::ModuleId;
use tokio::sync::{mpsc, oneshot, watch};
use wasmtime::Engine;
use wasmtime::component::Component;

use crate::compile_cache::{CodeKey, CompileCache, Saved};
use crate::compile_process::CompileProgram;
use crate::logic::{LoadError, MAX_LOGIC_BYTES};
use crate::one_line::one_line;

type Job = Pin<Box<dyn Future<Output = ()> + Send>>;

pub(crate) struct Compiler {
    source: Arc<Source>,
    loading: Queue,
    compiling: Queue,
}

/// Where the code of modules comes from.
struct Source {
    engine: Engine,
    program: CompileProgram,
    cache: Option<Arc<CompileCache>>,
}

/// A thread that does one job after the other.
struct Queue {
    jobs: mpsc::Sender<Job>,
}

/// What matters for this load of a module, next to the module itself.
#[derive(Default)]
pub(crate) struct Attempt {
    /// Without one it doesn't wait for the others.
    pub place: Option<Place>,
    /// Compiles it again when it went over a limit before.
    pub ignores_refusal: bool,
}

/// The order in which modules are compiled, whichever is read first.
#[derive(Clone, Default)]
pub(crate) struct Line(Arc<watch::Sender<BTreeSet<u32>>>);

/// A place in the line. The next one can go when it is dropped.
pub(crate) struct Place {
    line: Line,
    number: u32,
}

impl Line {
    /// The lowest number goes first.
    pub fn place(&self, number: u32) -> Place {
        self.0.send_modify(|places| {
            places.insert(number);
        });
        Place {
            line: self.clone(),
            number,
        }
    }
}

impl Place {
    async fn is_first(&self) {
        let is_first = |places: &BTreeSet<u32>| places.first() == Some(&self.number);
        let mut places = self.line.0.subscribe();
        places
            .wait_for(is_first)
            .await
            .expect("this place keeps the line");
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.line.0.send_modify(|places| {
            places.remove(&self.number);
        });
    }
}

impl Compiler {
    /// Starts the threads. They end when the sender of `running` is dropped, and a process that
    /// compiles then ends too.
    pub fn start(
        engine: Engine,
        program: CompileProgram,
        cache: Option<Arc<CompileCache>>,
        running: watch::Receiver<()>,
    ) -> Self {
        Compiler {
            source: Arc::new(Source {
                engine,
                program,
                cache,
            }),
            loading: Queue::start("module-loader", running.clone()),
            compiling: Queue::start("module-compiler", running),
        }
    }

    /// Gives the component with its code. A module that has to be compiled waits for its place in
    /// the line. Dropping the future ends the process that compiles it.
    pub async fn component(
        &self,
        module: &ModuleId,
        wasm: impl AsRef<[u8]> + Send + 'static,
        attempt: Attempt,
    ) -> Result<Component, LoadError> {
        if wasm.as_ref().len() > MAX_LOGIC_BYTES {
            return Err(LoadError::TooLarge);
        }
        let (source, module_id) = (Arc::clone(&self.source), module.clone());
        let look = async move {
            let key = CodeKey::new(&source.engine, wasm.as_ref(), source.program.limits());
            let saved = source.saved(&module_id, &key);
            (wasm, key, saved)
        };
        let (wasm, key, saved) = answer(self.loading.add(look).await).await?;
        match saved {
            Some(Err(_)) if attempt.ignores_refusal => {}
            Some(saved) => return saved,
            None => {}
        }
        if let Some(place) = &attempt.place {
            place.is_first().await;
        }
        let (source, module_id) = (Arc::clone(&self.source), module.clone());
        let compile = async move { source.compile(&module_id, wasm.as_ref(), &key).await };
        let compiled = self.compiling.add(compile).await;
        // From here the queue keeps the order.
        drop(attempt);
        answer(compiled).await?
    }

    /// Does this on the thread that also reads the cache.
    pub async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, LoadError> {
        answer(self.loading.add(async move { work() }).await).await
    }
}

/// Without an answer it panicked, and that was already reported.
async fn answer<T>(answer: oneshot::Receiver<T>) -> Result<T, LoadError> {
    answer
        .await
        .map_err(|_| LoadError::Compile("the compiler failed".to_owned()))
}

impl Queue {
    fn start(name: &'static str, mut running: watch::Receiver<()>) -> Self {
        let (jobs, mut queue) = mpsc::channel::<Job>(1);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime starts");
        let work = async move {
            while let Some(job) = queue.recv().await {
                // A task of its own, so a panic ends only this job.
                let _ = tokio::spawn(job).await;
            }
        };
        thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                lower_to_lowest(name);
                runtime.block_on(async {
                    tokio::select! {
                        biased;
                        _ = running.changed() => {}
                        () = work => {}
                    }
                });
            })
            .expect("the thread starts");
        Queue { jobs }
    }

    /// Adds a job after the ones that wait already. It waits for its place in the queue here, so a
    /// job that nobody waits for anymore is not in it. One that runs is ended when the receiver is
    /// dropped.
    async fn add<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
    ) -> oneshot::Receiver<T> {
        let (mut reply, answer) = oneshot::channel();
        let job = async move {
            tokio::select! {
                biased;
                () = reply.closed() => {}
                done = work => {
                    let _ = reply.send(done);
                }
            }
        };
        // When the thread has ended, the job is dropped, and that is how its caller knows.
        let _ = self.jobs.send(Box::pin(job)).await;
        answer
    }
}

impl Source {
    /// What an earlier compile gave, if that is still of use.
    fn saved(&self, module: &ModuleId, key: &CodeKey) -> Option<Result<Component, LoadError>> {
        let saved = self.cache.as_ref()?.read(module, key)?;
        match self.component_of(&saved) {
            Err(LoadError::Compile(problem)) => {
                tracing::warn!(%module, problem, "the compiled code of a module doesn't load, so it is made again");
                None
            }
            component => Some(component),
        }
    }

    async fn compile(
        &self,
        module: &ModuleId,
        wasm: &[u8],
        key: &CodeKey,
    ) -> Result<Component, LoadError> {
        let made = match self.program.compile(wasm).await {
            Ok(code) => Saved::Code(code),
            Err(LoadError::TooComplex(problem)) => Saved::Refusal(problem.into_owned()),
            Err(err) => return Err(err),
        };
        let component = self.component_of(&made);
        if !matches!(component, Err(LoadError::Compile(_)))
            && let Some(cache) = &self.cache
            && let Err(err) = cache.save(module, key, &made)
        {
            tracing::warn!(%module, %err, "can't keep the compiled code of a module, so the next start takes longer");
        }
        component
    }

    #[allow(unsafe_code)]
    fn component_of(&self, saved: &Saved) -> Result<Component, LoadError> {
        let code = match saved {
            Saved::Code(code) => code,
            Saved::Refusal(problem) => return Err(LoadError::TooComplex(problem.clone().into())),
        };
        // SAFETY: this is what a process of this app got from `Engine::precompile_component`,
        // through its stdout just now, or from the cache, which has checked it.
        unsafe { Component::deserialize(&self.engine, code) }
            .map_err(|err| LoadError::Compile(one_line(format_args!("{err:#}"))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::Duration;

    use streamline_test_module::WASM;
    use tempfile::TempDir;
    use tokio::runtime::Runtime;
    use tokio::task::JoinHandle;
    use tokio::time::timeout;
    use wasmtime::Config;

    use crate::compile_process::CompileLimits;
    use crate::compile_process::test_hooks::compile_program;
    use crate::compile_process::tests::{NEVER_READY, running, runs, slow_and_marked, wait_until};
    use crate::greedy_logic;
    use crate::runtime::engine;

    const WAIT: Duration = Duration::from_secs(20);

    struct Test {
        tasks: Runtime,
        folder: TempDir,
    }

    /// Ends when it is dropped.
    struct Started {
        compiler: Arc<Compiler>,
        _running: watch::Sender<()>,
    }

    impl Test {
        fn new() -> Self {
            Test {
                tasks: Runtime::new().unwrap(),
                folder: tempfile::tempdir().unwrap(),
            }
        }

        fn cache(&self) -> Arc<CompileCache> {
            Arc::new(CompileCache::new(self.folder.path().to_owned()))
        }

        fn start(&self, program: CompileProgram) -> Started {
            let (running, is_running) = watch::channel(());
            let compiler = Compiler::start(engine(), program, Some(self.cache()), is_running);
            Started {
                compiler: Arc::new(compiler),
                _running: running,
            }
        }

        fn load(
            &self,
            app: &Started,
            module: &str,
            wasm: &[u8],
            attempt: Attempt,
        ) -> JoinHandle<Result<Component, LoadError>> {
            let (compiler, module, wasm) = (
                Arc::clone(&app.compiler),
                module.parse().unwrap(),
                wasm.to_vec(),
            );
            self.tasks
                .spawn(async move { compiler.component(&module, wasm, attempt).await })
        }

        fn load_slow(&self, app: &Started) -> JoinHandle<Result<Component, LoadError>> {
            let slow = greedy_logic::slow();
            self.load(app, "com.mallory.slow", &slow, Attempt::default())
        }

        /// Compiling has the lowest priority, so on a busy computer it can take up to its limit.
        fn wait<T>(&self, work: impl Future<Output = T>) -> T {
            let limit = CompileLimits::default().time + WAIT;
            self.tasks
                .block_on(async { timeout(limit, work).await })
                .expect("it takes too long")
        }
    }

    fn at(place: Place) -> Attempt {
        Attempt {
            place: Some(place),
            ..Attempt::default()
        }
    }

    #[test]
    fn the_threads_end_with_the_runtime() {
        let test = Test::new();
        let Started { compiler, _running } = test.start(compile_program());

        drop(_running);

        test.wait(compiler.loading.jobs.closed());
        test.wait(compiler.compiling.jobs.closed());
    }

    #[test]
    fn one_module_compiles_at_a_time_and_quitting_ends_its_process() {
        let test = Test::new();
        let app = test.start(slow_and_marked("--app-quits"));

        let loads = [test.load_slow(&app), test.load_slow(&app)];
        wait_until("it never started", || runs("--app-quits"));
        thread::sleep(Duration::from_millis(500));
        assert_eq!(running("--app-quits"), 1);
        drop(app);

        wait_until("it still runs", || !runs("--app-quits"));
        for load in loads {
            assert!(test.wait(load).unwrap().is_err());
        }
        assert!(!runs("--app-quits"), "the next one started");
    }

    #[test]
    fn a_module_that_nobody_waits_for_anymore_stops_compiling() {
        let test = Test::new();
        let app = test.start(slow_and_marked("--module-gone"));

        let load = test.load_slow(&app);
        wait_until("it never started", || runs("--module-gone"));
        load.abort();

        wait_until("it still runs", || !runs("--module-gone"));
    }

    #[test]
    fn a_module_with_kept_code_waits_for_no_other_to_compile() {
        let test = Test::new();
        let jingles = "com.alice.jingles".parse().unwrap();
        let key = CodeKey::new(&engine(), WASM, CompileLimits::default());
        let code = Saved::Code(engine().precompile_component(WASM).unwrap());
        test.cache().save(&jingles, &key, &code).unwrap();
        let app = test.start(slow_and_marked(NEVER_READY));
        let line = Line::default();

        let other = test.load(&app, "com.mallory.slow", b"", at(line.place(1)));
        wait_until("it never started", || runs(NEVER_READY));
        let load = test.load(&app, "com.alice.jingles", WASM, at(line.place(2)));

        test.wait(load).unwrap().unwrap();
        assert!(!other.is_finished(), "it was over already");
    }

    /// It counted its instructions, and nothing says any more how many a call may use.
    #[test]
    fn code_of_an_older_app_with_other_settings_is_replaced() {
        let test = Test::new();
        let mut config = Config::new();
        config.epoch_interruption(true).consume_fuel(true);
        let older = Engine::new(&config).unwrap();
        let module = "com.alice.jingles".parse().unwrap();
        let older_key = CodeKey::new(&older, WASM, CompileLimits::default());
        let older_code = Saved::Code(older.precompile_component(WASM).unwrap());
        test.cache().save(&module, &older_key, &older_code).unwrap();
        let load = |program: CompileProgram| {
            let app = test.start(program);
            let load = test.load(&app, module.as_str(), WASM, Attempt::default());
            test.wait(load).unwrap().map(|_| ())
        };

        let without_compiling = load(CompileProgram::app_at("/no/such/program"));
        assert!(without_compiling.is_err(), "it runs the older code");
        load(compile_program()).unwrap();

        assert_eq!(test.cache().read(&module, &older_key), None);
        load(CompileProgram::app_at("/no/such/program")).unwrap();
    }

    #[test]
    fn modules_compile_in_the_order_of_their_places() {
        let test = Test::new();
        let app = test.start(compile_program());
        let line = Line::default();
        let first = line.place(1);

        let mut second = test.load(&app, "com.alice.jingles", WASM, at(line.place(2)));
        let waits = async { timeout(Duration::from_millis(500), &mut second).await };
        assert!(test.wait(waits).is_err(), "it is not its turn");
        assert!(!test.folder.path().join("com.alice.jingles.code").exists());

        let load = test.load(&app, "com.bob.wall", WASM, at(first));
        test.wait(load).unwrap().unwrap();
        test.wait(second).unwrap().unwrap();
    }

    #[test]
    fn a_module_that_went_over_a_limit_is_refused_at_once_unless_that_is_ignored() {
        let test = Test::new();
        let limits = CompileLimits {
            time: Duration::from_millis(200),
            ..CompileLimits::default()
        };
        let load = |program: CompileProgram, ignores_refusal| {
            let app = test.start(program.with_limits(limits));
            let attempt = Attempt {
                ignores_refusal,
                ..Attempt::default()
            };
            let load = test.load(&app, "com.mallory.slow", &greedy_logic::slow(), attempt);
            test.wait(load).unwrap().map(|_| ())
        };
        let nothing = || CompileProgram::app_at("/no/such/program");
        // That is not the module's own doing, so it is not kept.
        assert!(matches!(load(nothing(), false), Err(LoadError::Compile(_))));
        let too_slow = load(compile_program(), false).unwrap_err().to_string();
        assert!(too_slow.contains("too long"), "{too_slow}");

        assert_eq!(load(nothing(), false).unwrap_err().to_string(), too_slow);
        assert!(matches!(load(nothing(), true), Err(LoadError::Compile(_))));
    }

    #[test]
    fn a_module_with_kept_code_is_not_compiled_again_when_a_refusal_is_ignored() {
        let test = Test::new();
        for program in [
            compile_program(),
            CompileProgram::app_at("/no/such/program"),
        ] {
            let attempt = Attempt {
                ignores_refusal: true,
                ..Attempt::default()
            };
            let app = test.start(program);
            let load = test.load(&app, "com.alice.jingles", WASM, attempt);
            test.wait(load).unwrap().unwrap();
        }
    }
}
