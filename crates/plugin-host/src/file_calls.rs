//! The calls of plugins that can wait for a disk or a server, each on a thread of its own.
//!
//! Nothing stops such a call: one for a disk that doesn't answer has its thread for as long as the
//! system waits, also when nobody waits for the call any more. So one plugin has only so many of them,
//! all its instances together, and the threads that are left are for the others.

use std::collections::HashMap;
use std::panic::resume_unwind;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use streamline_plugin_api::ModuleId;
use tokio::runtime::Handle;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinError;

use crate::http::UPLOADS_OF_ONE_PLUGIN;
use crate::wasi::OPEN_OF_ONE_PLUGIN;

/// How many run at once. The next ones wait until there is room.
pub(crate) const FILE_CALLS: usize = 64;

/// How many of those can be of one plugin.
const OF_ONE_PLUGIN: usize = 16;

/// Of all plugins.
pub(crate) struct FileCalls {
    tasks: Handle,
    places: Arc<Semaphore>,
    waited: Arc<AtomicU64>,
    /// Also the ones that nothing runs of any more, because their last calls can still hang.
    plugins: Mutex<HashMap<ModuleId, Arc<PluginCalls>>>,
}

/// Of one plugin, with all its instances.
pub(crate) struct PluginCalls {
    module: ModuleId,
    tasks: Handle,
    places: Arc<Semaphore>,
    of_all: Arc<Semaphore>,
    waited: Arc<AtomicU64>,
    has_warned: AtomicBool,
    /// Has a permit for every file and connection that it can still open.
    pub(crate) open: Arc<Semaphore>,
    /// Has a permit for every byte that the bodies of its requests can still have.
    pub(crate) uploads: Arc<Semaphore>,
}

/// Room for one call. The call itself has it, and not who waits for it.
struct Place {
    _of_plugin: OwnedSemaphorePermit,
    _of_all: OwnedSemaphorePermit,
}

impl FileCalls {
    /// `tasks` has at least [`FILE_CALLS`] threads for what blocks one.
    pub(crate) fn new(tasks: Handle) -> Self {
        FileCalls {
            tasks,
            places: Arc::new(Semaphore::new(FILE_CALLS)),
            waited: Arc::default(),
            plugins: Mutex::default(),
        }
    }

    pub(crate) fn of(&self, module: &ModuleId) -> Arc<PluginCalls> {
        let mut plugins = self.plugins.lock().unwrap_or_else(PoisonError::into_inner);
        let calls = plugins.entry(module.clone()).or_insert_with(|| {
            Arc::new(PluginCalls {
                module: module.clone(),
                tasks: self.tasks.clone(),
                places: Arc::new(Semaphore::new(OF_ONE_PLUGIN)),
                of_all: Arc::clone(&self.places),
                waited: Arc::clone(&self.waited),
                has_warned: AtomicBool::new(false),
                open: Arc::new(Semaphore::new(OPEN_OF_ONE_PLUGIN)),
                uploads: Arc::new(Semaphore::new(UPLOADS_OF_ONE_PLUGIN)),
            })
        });
        Arc::clone(calls)
    }

    /// How many calls had to wait for others since the start.
    pub(crate) fn waited(&self) -> u64 {
        self.waited.load(Ordering::Relaxed)
    }
}

impl PluginCalls {
    async fn place(&self) -> Place {
        if self.places.available_permits() == 0 || self.of_all.available_permits() == 0 {
            self.waited.fetch_add(1, Ordering::Relaxed);
            if !self.has_warned.swap(true, Ordering::Relaxed) {
                tracing::warn!(
                    module = %self.module,
                    of_this_plugin = OF_ONE_PLUGIN - self.places.available_permits(),
                    of_all_plugins = FILE_CALLS - self.of_all.available_permits(),
                    "a plugin waits with a file or a server, because too many others still wait for theirs"
                );
            }
        }
        let one_of = |places: &Arc<Semaphore>| {
            let place = Arc::clone(places).acquire_owned();
            async { place.await.expect("nobody closes it") }
        };
        Place {
            _of_plugin: one_of(&self.places).await,
            _of_all: one_of(&self.of_all).await,
        }
    }

    /// Does something that can block the thread. Once it has begun it goes on to its end.
    pub(crate) async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> T {
        let place = self.place().await;
        let work = self.tasks.spawn_blocking(move || {
            let done = work();
            drop(place);
            done
        });
        work.await.unwrap_or_else(go_on_with_the_panic)
    }

    /// The same for something of the library that blocks a thread of these.
    pub(crate) async fn follow<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
    ) -> T {
        let place = self.place().await;
        let work = self.tasks.spawn(async {
            let done = work.await;
            drop(place);
            done
        });
        work.await.unwrap_or_else(go_on_with_the_panic)
    }

    /// Has it run when there is room, without anyone who waits for it. When the app quits before that,
    /// it never runs.
    pub(crate) fn run_later(self: &Arc<Self>, work: impl FnOnce() + Send + 'static) {
        let calls = Arc::clone(self);
        self.tasks.spawn(async move { calls.run(work).await });
    }
}

fn go_on_with_the_panic<T>(err: JoinError) -> T {
    resume_unwind(err.into_panic())
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use tokio::time::timeout;

    use super::*;

    const A_MOMENT: Duration = Duration::from_millis(20);

    /// Files on a disk that doesn't answer until the sender is dropped.
    #[derive(Clone)]
    struct DeadDisk(Arc<Mutex<mpsc::Receiver<()>>>);

    impl DeadDisk {
        fn new() -> (mpsc::Sender<()>, Self) {
            let (answers, disk) = mpsc::channel();
            (answers, DeadDisk(Arc::new(Mutex::new(disk))))
        }

        /// Asks for so many files, and doesn't wait for them.
        async fn hang(&self, calls: &PluginCalls, times: usize) {
            for _ in 0..times {
                let disk = self.clone();
                let call = calls.run(move || disk.0.lock().unwrap().recv().is_ok());
                assert!(timeout(A_MOMENT, call).await.is_err());
            }
        }
    }

    fn plugin(calls: &FileCalls, name: &str) -> Arc<PluginCalls> {
        calls.of(&format!("com.alice.{name}").parse().unwrap())
    }

    #[tokio::test]
    async fn the_calls_that_hang_of_a_plugin_count_when_nobody_waits_for_them() {
        let calls = FileCalls::new(Handle::current());
        let (answers, disk) = DeadDisk::new();
        disk.hang(&plugin(&calls, "a"), OF_ONE_PLUGIN).await;
        assert_eq!(calls.waited(), 0);

        // As when its window is closed and opened again.
        let a = plugin(&calls, "a");
        assert!(timeout(A_MOMENT, a.run(|| ())).await.is_err());
        assert!(timeout(A_MOMENT, a.follow(async {})).await.is_err());
        assert_eq!(calls.waited(), 2);
        plugin(&calls, "b").run(|| ()).await;
        assert_eq!(calls.waited(), 2);

        drop(answers);
        a.run(|| ()).await;
    }

    #[tokio::test]
    async fn so_many_calls_of_all_plugins_run_at_once() {
        let calls = FileCalls::new(Handle::current());
        let (answers, disk) = DeadDisk::new();
        for name in ["a", "b", "c", "d"] {
            let calls = plugin(&calls, name);
            disk.hang(&calls, FILE_CALLS / 4).await;
        }

        let e = plugin(&calls, "e");
        assert!(timeout(A_MOMENT, e.run(|| ())).await.is_err());
        assert_eq!(calls.waited(), 1);

        drop(answers);
        e.run(|| ()).await;
    }

    /// A lookup is a task that has a thread of the library.
    #[tokio::test]
    async fn a_lookup_that_hangs_counts_when_nobody_waits_for_it() {
        let calls = FileCalls::new(Handle::current());
        let a = plugin(&calls, "a");
        let answers = Arc::new(Semaphore::new(0));
        for _ in 0..OF_ONE_PLUGIN {
            let answers = Arc::clone(&answers);
            let lookup = a.follow(async move { drop(answers.acquire().await) });
            assert!(timeout(A_MOMENT, lookup).await.is_err());
        }
        assert!(timeout(A_MOMENT, a.run(|| ())).await.is_err());

        answers.add_permits(1);
        a.run(|| ()).await;
    }
}
