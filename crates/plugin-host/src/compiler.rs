//! The thread that gets the code of modules, one module at a time and at the lowest priority.
//!
//! It takes the code from the cache, or waits for a process that compiles. However long that takes,
//! it only keeps other modules waiting.

use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::thread;

use streamline_core::priority::lower_to_lowest;
use streamline_plugin_api::ModuleId;
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, watch};
use wasmtime::Engine;
use wasmtime::component::Component;

use crate::compile_cache::{CodeKey, CompileCache};
use crate::compile_process::CompileProgram;
use crate::logic::{LoadError, MAX_LOGIC_BYTES};
use crate::one_line::one_line;

type Job = Box<dyn FnOnce(&Compiler) + Send>;

/// Where jobs for the [`Compiler`] go.
pub(crate) struct CompilerQueue {
    jobs: mpsc::Sender<Job>,
}

pub(crate) struct Compiler {
    engine: Engine,
    program: CompileProgram,
    cache: Option<Arc<CompileCache>>,
    waiting: Runtime,
    running: watch::Receiver<()>,
}

impl CompilerQueue {
    /// Starts the thread. It ends when the sender of `running` is dropped, and a process that
    /// compiles then ends too.
    pub fn start(
        engine: Engine,
        program: CompileProgram,
        cache: Option<Arc<CompileCache>>,
        running: watch::Receiver<()>,
    ) -> Self {
        let (jobs, mut queue) = mpsc::channel::<Job>(1);
        let compiler = Compiler {
            engine,
            program,
            cache,
            waiting: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime starts"),
            running,
        };
        thread::Builder::new()
            .name("module-compiler".to_owned())
            .spawn(move || {
                lower_to_lowest("module-compiler");
                while let Some(job) = compiler.unless_it_stops(queue.recv()).flatten() {
                    // A panic was already reported. Whoever waits for the job sees it end.
                    let _ = catch_unwind(AssertUnwindSafe(|| job(&compiler)));
                }
            })
            .expect("the module-compiler thread starts");
        CompilerQueue { jobs }
    }

    /// Runs a job after the ones that wait already. It waits for its place in the queue here, so
    /// a job that nobody waits for anymore is not in it.
    pub async fn run(&self, job: impl FnOnce(&Compiler) + Send + 'static) {
        // When the thread has ended, the job is dropped, and that is how its caller knows.
        let _ = self.jobs.send(Box::new(job)).await;
    }
}

impl Compiler {
    /// Gives the component with its code. When `is_abandoned` comes back before there is any, a
    /// process that compiles it is ended.
    pub fn component(
        &self,
        module: &ModuleId,
        wasm: &[u8],
        is_abandoned: impl Future<Output = ()>,
    ) -> Result<Component, LoadError> {
        if wasm.len() > MAX_LOGIC_BYTES {
            return Err(LoadError::TooLarge);
        }
        let key = CodeKey::new(&self.engine, wasm);
        let saved = self
            .cache
            .as_ref()
            .and_then(|cache| cache.read(module, &key));
        if let Some(code) = saved {
            return self.component_of(&code);
        }
        let compiled = async {
            tokio::select! {
                biased;
                () = is_abandoned => Err(LoadError::Stopped),
                code = self.program.compile(wasm) => code,
            }
        };
        let code = self
            .unless_it_stops(compiled)
            .unwrap_or(Err(LoadError::Stopped))?;
        let component = self.component_of(&code)?;
        if let Some(cache) = &self.cache
            && let Err(err) = cache.save(module, &key, &code)
        {
            tracing::warn!(%module, %err, "can't keep the compiled code of a module, so the next start takes longer");
        }
        Ok(component)
    }

    #[allow(unsafe_code)]
    fn component_of(&self, code: &[u8]) -> Result<Component, LoadError> {
        // SAFETY: this is what a process of this app got from `Engine::precompile_component`,
        // through its stdout just now, or from the cache, which has checked it.
        unsafe { Component::deserialize(&self.engine, code) }
            .map_err(|err| LoadError::Compile(one_line(format_args!("{err:#}"))))
    }

    /// `None` when the app quits before it is done.
    fn unless_it_stops<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        let mut running = self.running.clone();
        self.waiting.block_on(async {
            tokio::select! {
                biased;
                _ = running.changed() => None,
                done = work => Some(done),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::Duration;

    use crate::compile_process::test_hooks::{block_on, compile_program};
    use crate::compile_process::tests::{running, runs, slow_and_marked, wait_until};
    use crate::greedy_logic;
    use crate::runtime::engine;

    #[test]
    fn the_thread_ends_with_the_runtime() {
        let (running, is_running) = watch::channel(());
        let compiler = CompilerQueue::start(engine(), compile_program(), None, is_running);

        drop(running);

        block_on(async {
            tokio::time::timeout(Duration::from_secs(5), compiler.jobs.closed()).await
        })
        .expect("it still waits for jobs");
    }

    /// Asks for the slow component, and gives what comes of it.
    fn load_slow(
        compiler: &CompilerQueue,
        is_abandoned: impl Future<Output = ()> + Send + 'static,
    ) -> std::sync::mpsc::Receiver<Result<Component, LoadError>> {
        let (reply, loaded) = std::sync::mpsc::channel();
        block_on(compiler.run(move |compiler| {
            let module = "com.alice.jingles".parse().unwrap();
            let _ = reply.send(compiler.component(&module, &greedy_logic::slow(), is_abandoned));
        }));
        loaded
    }

    #[test]
    fn one_module_compiles_at_a_time_and_quitting_ends_its_process() {
        let (app, is_running) = watch::channel(());
        let program = slow_and_marked("--app-quits");
        let compiler = CompilerQueue::start(engine(), program, None, is_running);

        let first = load_slow(&compiler, std::future::pending());
        let second = load_slow(&compiler, std::future::pending());
        wait_until("it never started", || runs("--app-quits"));
        thread::sleep(Duration::from_millis(500));
        assert_eq!(running("--app-quits"), 1);
        drop(app);

        wait_until("it still runs", || !runs("--app-quits"));
        let stopped = first.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(stopped, Err(LoadError::Stopped)));
        second.recv().expect_err("the next one started");
    }

    #[test]
    fn a_module_that_nobody_waits_for_anymore_stops_compiling() {
        let (_app, is_running) = watch::channel(());
        let program = slow_and_marked("--module-gone");
        let compiler = CompilerQueue::start(engine(), program, None, is_running);
        let (module, is_gone) = tokio::sync::oneshot::channel::<()>();

        let loaded = load_slow(&compiler, async {
            let _ = is_gone.await;
        });
        wait_until("it never started", || runs("--module-gone"));
        drop(module);

        let stopped = loaded.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(stopped, Err(LoadError::Stopped)));
        wait_until("it still runs", || !runs("--module-gone"));
    }
}
