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
        place: Option<Place>,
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
        if let Some(saved) = saved {
            return saved;
        }
        if let Some(place) = &place {
            place.is_first().await;
        }
        let (source, module_id) = (Arc::clone(&self.source), module.clone());
        let compile = async move { source.compile(&module_id, wasm.as_ref(), &key).await };
        let compiled = self.compiling.add(compile).await;
        // From here the queue keeps the order.
        drop(place);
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

    use crate::compile_process::CompileLimits;
    use crate::compile_process::test_hooks::compile_program;
    use crate::compile_process::tests::{running, runs, slow_and_marked, wait_until};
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
            place: Option<Place>,
        ) -> JoinHandle<Result<Component, LoadError>> {
            let (compiler, module, wasm) = (
                Arc::clone(&app.compiler),
                module.parse().unwrap(),
                wasm.to_vec(),
            );
            self.tasks
                .spawn(async move { compiler.component(&module, wasm, place).await })
        }

        fn load_slow(&self, app: &Started) -> JoinHandle<Result<Component, LoadError>> {
            self.load(app, "com.mallory.slow", &greedy_logic::slow(), None)
        }

        fn wait<T>(&self, work: impl Future<Output = T>) -> T {
            self.tasks
                .block_on(async { timeout(WAIT, work).await })
                .expect("it takes too long")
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
        let first_start = test.start(compile_program());
        let load = test.load(&first_start, "com.alice.jingles", WASM, None);
        test.wait(load).unwrap().unwrap();
        let app = test.start(slow_and_marked("--holds-up"));
        let line = Line::default();

        let _slow = test.load(
            &app,
            "com.mallory.slow",
            &greedy_logic::slow(),
            Some(line.place(1)),
        );
        wait_until("it never started", || runs("--holds-up"));
        let load = test.load(&app, "com.alice.jingles", WASM, Some(line.place(2)));

        test.wait(load).unwrap().unwrap();
        assert!(runs("--holds-up"), "it was over already");
    }

    #[test]
    fn modules_compile_in_the_order_of_their_places() {
        let test = Test::new();
        let app = test.start(compile_program());
        let line = Line::default();
        let first = line.place(1);

        let mut second = test.load(&app, "com.alice.jingles", WASM, Some(line.place(2)));
        let waits = async { timeout(Duration::from_millis(500), &mut second).await };
        assert!(test.wait(waits).is_err(), "it is not its turn");
        assert!(!test.folder.path().join("com.alice.jingles.code").exists());

        let load = test.load(&app, "com.bob.wall", WASM, Some(first));
        test.wait(load).unwrap().unwrap();
        test.wait(second).unwrap().unwrap();
    }

    #[test]
    fn a_module_that_went_over_a_limit_is_refused_at_once_until_that_is_forgotten() {
        let test = Test::new();
        let limits = CompileLimits {
            time: Duration::from_millis(200),
            ..CompileLimits::default()
        };
        let load = |program: CompileProgram| {
            let app = test.start(program.with_limits(limits));
            test.wait(test.load_slow(&app)).unwrap().map(|_| ())
        };
        let too_slow = load(compile_program()).unwrap_err().to_string();
        assert!(too_slow.contains("too long"), "{too_slow}");
        let nothing = || CompileProgram::app_at("/no/such/program");

        assert_eq!(load(nothing()).unwrap_err().to_string(), too_slow);

        let module = "com.mallory.slow".parse().unwrap();
        test.cache().forget(&module).unwrap();
        assert!(matches!(load(nothing()), Err(LoadError::Compile(_))));
        // That was not the module's own doing, so it is not kept.
        let again = load(compile_program()).unwrap_err().to_string();
        assert_eq!(again, too_slow);
    }
}
