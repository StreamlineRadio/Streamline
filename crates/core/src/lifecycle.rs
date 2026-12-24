//! App lifecycle: start, ready and quit, plus the hooks that run in the shutdown order.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Phase {
    Starting,
    Running,
    Quitting,
    Stopped,
}

/// Shutdown runs these stages in declaration order. Each is done, or timed out, before the next
/// one starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ShutdownStage {
    Jobs,
    BackgroundWork,
    Encoders,
    EngineAndDevices,
    Modules,
    Db,
    AppUpdate,
}

impl ShutdownStage {
    pub const ALL: [Self; 7] = [
        Self::Jobs,
        Self::BackgroundWork,
        Self::Encoders,
        Self::EngineAndDevices,
        Self::Modules,
        Self::Db,
        Self::AppUpdate,
    ];

    /// How long shutdown waits for the stage before it logs what is still running and moves on.
    pub const fn timeout(self) -> Duration {
        Duration::from_secs(match self {
            Self::Jobs => 3,
            Self::BackgroundWork => 2,
            Self::Encoders => 3,
            Self::EngineAndDevices => 2,
            Self::Modules => 2,
            Self::Db => 5,
            Self::AppUpdate => 5,
        })
    }
}

type ShutdownHook = Box<dyn FnOnce() + Send>;

/// Hooks never run under the lock, so the audio, encode and network threads can read the phase
/// and register hooks while the main thread is stalled, or busy in a slow shutdown hook.
pub struct Lifecycle {
    phase: AtomicU8,
    hooks: Mutex<BTreeMap<ShutdownStage, Vec<(String, ShutdownHook)>>>,
    timeout: fn(ShutdownStage) -> Duration,
}

impl Lifecycle {
    pub fn new() -> Self {
        Self::with_timeouts(ShutdownStage::timeout)
    }

    /// A lifecycle with its own timeout for each stage, for tests that need a stage to time out.
    pub fn with_timeouts(timeout: fn(ShutdownStage) -> Duration) -> Self {
        Self {
            phase: AtomicU8::new(Phase::Starting as u8),
            hooks: Mutex::new(BTreeMap::new()),
            timeout,
        }
    }

    pub fn phase(&self) -> Phase {
        match self.phase.load(Ordering::Acquire) {
            0 => Phase::Starting,
            1 => Phase::Running,
            2 => Phase::Quitting,
            _ => Phase::Stopped,
        }
    }

    pub fn mark_ready(&self) {
        let _ = self.phase.compare_exchange(
            Phase::Starting as u8,
            Phase::Running as u8,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    /// `name` is what the log says shutdown waited for. A hook registered after quit began runs
    /// at once, on the caller's thread.
    pub fn on_shutdown(
        &self,
        stage: ShutdownStage,
        name: impl Into<String>,
        hook: impl FnOnce() + Send + 'static,
    ) {
        let mut hooks = self.hooks.lock().unwrap_or_else(PoisonError::into_inner);
        if self.phase() >= Phase::Quitting {
            drop(hooks);
            hook();
            return;
        }
        hooks
            .entry(stage)
            .or_default()
            .push((name.into(), Box::new(hook)));
    }

    /// Runs the stages in order. The hooks of a stage run at the same time, each on a thread of
    /// its own, and a stage that is not done after its timeout is logged and left behind. Only
    /// the first call does anything: a second request to quit is ignored.
    pub fn shutdown(&self) {
        let stages = {
            let mut hooks = self.hooks.lock().unwrap_or_else(PoisonError::into_inner);
            let previous = self
                .phase
                .fetch_max(Phase::Quitting as u8, Ordering::AcqRel);
            if previous >= Phase::Quitting as u8 {
                return;
            }
            std::mem::take(&mut *hooks)
        };
        for (stage, hooks) in stages {
            run_stage(stage, (self.timeout)(stage), hooks);
        }
        self.phase.store(Phase::Stopped as u8, Ordering::Release);
    }
}

impl Default for Lifecycle {
    fn default() -> Self {
        Self::new()
    }
}

fn run_stage(stage: ShutdownStage, timeout: Duration, hooks: Vec<(String, ShutdownHook)>) {
    let started = Instant::now();
    let (finished_sender, finished) = mpsc::channel();
    let mut running = BTreeMap::new();
    for (index, (name, hook)) in hooks.into_iter().enumerate() {
        let finished_sender = finished_sender.clone();
        thread::Builder::new()
            .name(format!("shutdown {name}"))
            .spawn(move || {
                let panicked = catch_unwind(AssertUnwindSafe(hook)).is_err();
                let _ = finished_sender.send((index, panicked));
            })
            .expect("a shutdown thread starts");
        running.insert(index, name);
    }
    drop(finished_sender);
    tracing::info!(?stage, waiting_for = %names(&running), "shutting down");

    let deadline = started + timeout;
    while !running.is_empty() {
        match finished.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok((index, panicked)) => {
                let name = running.remove(&index).unwrap_or_default();
                if panicked {
                    tracing::error!(?stage, hook = %name, "a shutdown hook panicked");
                }
            }
            Err(_) => break,
        }
    }
    if running.is_empty() {
        tracing::info!(?stage, elapsed = ?started.elapsed(), "shutdown stage done");
    } else if stage == ShutdownStage::Db {
        tracing::error!(
            ?stage,
            ?timeout,
            still_running = %names(&running),
            "shutdown stage timed out, moving on, writes may be lost"
        );
    } else {
        tracing::warn!(
            ?stage,
            ?timeout,
            still_running = %names(&running),
            "shutdown stage timed out, moving on"
        );
    }
}

fn names(running: &BTreeMap<usize, String>) -> String {
    running
        .values()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    const WAIT: Duration = Duration::from_secs(10);

    fn recorder() -> (
        Arc<Mutex<Vec<&'static str>>>,
        impl Fn(&'static str) -> ShutdownHook,
    ) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let log_for_hooks = Arc::clone(&log);
        let make_hook = move |name: &'static str| -> ShutdownHook {
            let log = Arc::clone(&log_for_hooks);
            Box::new(move || log.lock().unwrap().push(name))
        };
        (log, make_hook)
    }

    /// Runs `shutdown` on a thread of its own, so a test fails instead of hanging when it never
    /// comes back.
    fn shutdown_in_background(lifecycle: &Arc<Lifecycle>) -> mpsc::Receiver<()> {
        let (done_sender, done) = mpsc::channel();
        let lifecycle = Arc::clone(lifecycle);
        thread::spawn(move || {
            lifecycle.shutdown();
            let _ = done_sender.send(());
        });
        done
    }

    #[test]
    fn moves_through_the_phases() {
        let lifecycle = Lifecycle::new();
        assert_eq!(lifecycle.phase(), Phase::Starting);
        lifecycle.mark_ready();
        assert_eq!(lifecycle.phase(), Phase::Running);
        lifecycle.shutdown();
        assert_eq!(lifecycle.phase(), Phase::Stopped);
    }

    #[test]
    fn runs_hooks_in_the_shutdown_order() {
        let lifecycle = Lifecycle::with_timeouts(|_| WAIT);
        let (log, hook) = recorder();
        lifecycle.on_shutdown(ShutdownStage::AppUpdate, "update", hook("update"));
        lifecycle.on_shutdown(ShutdownStage::Db, "db", hook("db"));
        lifecycle.on_shutdown(ShutdownStage::Encoders, "encoder", hook("encoder"));
        lifecycle.on_shutdown(ShutdownStage::Jobs, "jobs", hook("jobs"));
        lifecycle.on_shutdown(ShutdownStage::Modules, "modules", hook("modules"));
        lifecycle.on_shutdown(ShutdownStage::EngineAndDevices, "engine", hook("engine"));
        lifecycle.on_shutdown(ShutdownStage::BackgroundWork, "scan", hook("scan"));

        lifecycle.shutdown();

        assert_eq!(
            *log.lock().unwrap(),
            [
                "jobs", "scan", "encoder", "engine", "modules", "db", "update"
            ]
        );
    }

    #[test]
    fn a_stage_is_done_before_the_next_one_starts() {
        let lifecycle = Lifecycle::with_timeouts(|_| WAIT);
        let (log, hook) = recorder();
        for (name, delay) in [("slow encoder", 50), ("quick encoder", 0)] {
            let log = Arc::clone(&log);
            lifecycle.on_shutdown(ShutdownStage::Encoders, name, move || {
                thread::sleep(Duration::from_millis(delay));
                log.lock().unwrap().push(name);
            });
        }
        lifecycle.on_shutdown(ShutdownStage::EngineAndDevices, "engine", hook("engine"));

        lifecycle.shutdown();

        assert_eq!(log.lock().unwrap().last(), Some(&"engine"));
        assert_eq!(log.lock().unwrap().len(), 3);
    }

    #[test]
    fn shutdown_runs_each_hook_once() {
        let lifecycle = Lifecycle::with_timeouts(|_| WAIT);
        let (log, hook) = recorder();
        lifecycle.on_shutdown(ShutdownStage::Db, "db", hook("db"));

        lifecycle.shutdown();
        lifecycle.shutdown();

        assert_eq!(*log.lock().unwrap(), ["db"]);
    }

    #[test]
    fn hook_registered_after_quit_began_runs_at_once() {
        let lifecycle = Lifecycle::with_timeouts(|_| WAIT);
        lifecycle.shutdown();
        let (log, hook) = recorder();

        lifecycle.on_shutdown(
            ShutdownStage::Encoders,
            "late encoder",
            hook("late encoder"),
        );

        assert_eq!(*log.lock().unwrap(), ["late encoder"]);
    }

    #[test]
    fn mark_ready_after_quit_began_keeps_the_phase() {
        let lifecycle = Lifecycle::with_timeouts(|_| WAIT);
        lifecycle.shutdown();
        lifecycle.mark_ready();
        assert_eq!(lifecycle.phase(), Phase::Stopped);
    }

    #[test]
    fn a_hung_stage_times_out_and_the_later_stages_still_run() {
        let lifecycle = Arc::new(Lifecycle::with_timeouts(|stage| match stage {
            ShutdownStage::Encoders => Duration::from_millis(50),
            _ => WAIT,
        }));
        let (log, hook) = recorder();
        let (release, released) = mpsc::channel::<()>();
        lifecycle.on_shutdown(ShutdownStage::Encoders, "hung encoder", move || {
            let _ = released.recv();
        });
        lifecycle.on_shutdown(ShutdownStage::Db, "db", hook("db"));
        lifecycle.on_shutdown(ShutdownStage::AppUpdate, "update", hook("update"));

        let done = shutdown_in_background(&lifecycle);

        done.recv_timeout(WAIT)
            .expect("shutdown came back with a hook still hung");
        assert_eq!(*log.lock().unwrap(), ["db", "update"]);
        assert_eq!(lifecycle.phase(), Phase::Stopped);
        drop(release);
    }

    #[test]
    fn a_hung_hook_does_not_hold_back_the_others_in_its_stage() {
        let lifecycle = Arc::new(Lifecycle::with_timeouts(|_| WAIT));
        let (release, released) = mpsc::channel::<()>();
        let (sibling_sender, sibling_ran) = mpsc::channel();
        lifecycle.on_shutdown(ShutdownStage::Encoders, "hung encoder", move || {
            let _ = released.recv();
        });
        lifecycle.on_shutdown(ShutdownStage::Encoders, "other encoder", move || {
            sibling_sender.send(()).unwrap();
        });

        let done = shutdown_in_background(&lifecycle);

        sibling_ran
            .recv_timeout(WAIT)
            .expect("the other encoder stopped while the first was hung");
        assert!(done.try_recv().is_err());
        drop(release);
        done.recv_timeout(WAIT).expect("shutdown finished");
    }

    #[test]
    fn a_panicking_hook_does_not_stop_the_shutdown() {
        let lifecycle = Lifecycle::with_timeouts(|_| WAIT);
        let (log, hook) = recorder();
        lifecycle.on_shutdown(ShutdownStage::Jobs, "jobs", || panic!("cannot stop"));
        lifecycle.on_shutdown(ShutdownStage::Db, "db", hook("db"));

        lifecycle.shutdown();

        assert_eq!(*log.lock().unwrap(), ["db"]);
        assert_eq!(lifecycle.phase(), Phase::Stopped);
    }

    #[test]
    fn a_second_quit_while_the_first_is_still_running_is_ignored() {
        let lifecycle = Arc::new(Lifecycle::with_timeouts(|_| WAIT));
        let (release, released) = mpsc::channel::<()>();
        let (started_sender, started) = mpsc::channel();
        lifecycle.on_shutdown(ShutdownStage::Jobs, "slow job", move || {
            started_sender.send(()).unwrap();
            let _ = released.recv();
        });
        let first = shutdown_in_background(&lifecycle);
        started.recv_timeout(WAIT).expect("the first quit started");

        lifecycle.shutdown();

        assert_eq!(lifecycle.phase(), Phase::Quitting);
        assert!(first.try_recv().is_err());
        drop(release);
        first.recv_timeout(WAIT).expect("the first quit finished");
        assert_eq!(lifecycle.phase(), Phase::Stopped);
    }
}
