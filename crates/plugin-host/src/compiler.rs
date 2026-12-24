//! The threads that compile the logic of modules.
//!
//! wasmtime compiles with rayon, on the pool that the caller is on. A worker that waits there does
//! other jobs of that pool first, such as a scan of the library. So this is a pool of its own, at
//! the lowest priority. However long a module takes to compile, it only keeps other modules
//! waiting.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::thread;

use streamline_core::pool::background_thread_count;
use streamline_core::priority::lower_to_lowest;
use tokio::sync::{mpsc, watch};

/// This many compile 1 MB of code in 0.4 seconds, and most modules are far smaller. Each works on
/// a function of its own, so with more of them a greedy module could also take more memory.
pub(crate) const MAX_THREADS: usize = 4;

type Job = Box<dyn FnOnce() + Send>;

pub(crate) struct Compiler {
    jobs: mpsc::Sender<Job>,
}

impl Compiler {
    /// Ends when the sender of `running` is dropped. A job that runs then can't be stopped: it
    /// ends by itself or with the app.
    pub(crate) fn start(mut running: watch::Receiver<()>) -> Self {
        let (jobs, mut waiting) = mpsc::channel::<Job>(1);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(background_thread_count().min(MAX_THREADS))
            .thread_name(|index| format!("module-compiler-{index}"))
            .start_handler(|index| lower_to_lowest(&format!("module-compiler-{index}")))
            .build()
            .expect("the module-compiler threads start");
        let queue = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime without I/O starts");
        thread::Builder::new()
            .name("module-compiler".to_owned())
            .spawn(move || {
                while let Some(job) = queue.block_on(async {
                    tokio::select! {
                        biased;
                        _ = running.changed() => None,
                        job = waiting.recv() => job,
                    }
                }) {
                    // A panic was already reported. Whoever waits for the job sees it end.
                    let _ = catch_unwind(AssertUnwindSafe(|| pool.install(job)));
                }
            })
            .expect("the module-compiler thread starts");
        Compiler { jobs }
    }

    /// Runs a job after the ones that wait already. It waits for its place in the queue here, so
    /// a job that nobody waits for anymore is not in it.
    pub(crate) async fn run(&self, job: impl FnOnce() + Send + 'static) {
        // When the threads have ended, the job is dropped, and that is how its caller knows.
        let _ = self.jobs.send(Box::new(job)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::Duration;

    #[test]
    fn the_thread_ends_with_the_runtime() {
        let (running, is_running) = watch::channel(());
        let compiler = Compiler::start(is_running);

        drop(running);

        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(5), compiler.jobs.closed()).await
            })
            .expect("it still waits for jobs");
    }
}
