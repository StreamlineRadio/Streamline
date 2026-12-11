//! App lifecycle: start, ready and quit, plus the hooks that run in the shutdown order.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, PoisonError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Phase {
    Starting,
    Running,
    Quitting,
    Stopped,
}

/// Shutdown runs these stages in declaration order.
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

type ShutdownHook = Box<dyn FnOnce() + Send>;

/// Hooks never run under the lock, so the audio, encode and network threads can read the phase
/// and register hooks while the main thread is stalled, or busy in a slow shutdown hook.
pub struct Lifecycle {
    phase: AtomicU8,
    hooks: Mutex<Vec<(ShutdownStage, ShutdownHook)>>,
}

impl Lifecycle {
    pub fn new() -> Self {
        Self {
            phase: AtomicU8::new(Phase::Starting as u8),
            hooks: Mutex::new(Vec::new()),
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

    /// A hook registered after quit began runs at once, on the caller's thread.
    pub fn on_shutdown(&self, stage: ShutdownStage, hook: impl FnOnce() + Send + 'static) {
        let mut hooks = self.hooks.lock().unwrap_or_else(PoisonError::into_inner);
        if self.phase() >= Phase::Quitting {
            drop(hooks);
            hook();
            return;
        }
        hooks.push((stage, Box::new(hook)));
    }

    /// Runs every hook in stage order, then in registration order within a stage. Only the
    /// first call does anything.
    pub fn shutdown(&self) {
        let mut hooks = {
            let mut hooks = self.hooks.lock().unwrap_or_else(PoisonError::into_inner);
            let previous = self
                .phase
                .fetch_max(Phase::Quitting as u8, Ordering::AcqRel);
            if previous >= Phase::Quitting as u8 {
                return;
            }
            std::mem::take(&mut *hooks)
        };
        hooks.sort_by_key(|(stage, _)| *stage);
        for (_, hook) in hooks {
            hook();
        }
        self.phase.store(Phase::Stopped as u8, Ordering::Release);
    }
}

impl Default for Lifecycle {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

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
        let lifecycle = Lifecycle::new();
        let (log, hook) = recorder();
        lifecycle.on_shutdown(ShutdownStage::AppUpdate, hook("update"));
        lifecycle.on_shutdown(ShutdownStage::Db, hook("db"));
        lifecycle.on_shutdown(ShutdownStage::Encoders, hook("encoder a"));
        lifecycle.on_shutdown(ShutdownStage::Jobs, hook("jobs"));
        lifecycle.on_shutdown(ShutdownStage::Encoders, hook("encoder b"));
        lifecycle.on_shutdown(ShutdownStage::Modules, hook("modules"));
        lifecycle.on_shutdown(ShutdownStage::EngineAndDevices, hook("engine"));
        lifecycle.on_shutdown(ShutdownStage::BackgroundWork, hook("scan"));

        lifecycle.shutdown();

        assert_eq!(
            *log.lock().unwrap(),
            [
                "jobs",
                "scan",
                "encoder a",
                "encoder b",
                "engine",
                "modules",
                "db",
                "update"
            ]
        );
    }

    #[test]
    fn shutdown_runs_each_hook_once() {
        let lifecycle = Lifecycle::new();
        let (log, hook) = recorder();
        lifecycle.on_shutdown(ShutdownStage::Db, hook("db"));

        lifecycle.shutdown();
        lifecycle.shutdown();

        assert_eq!(*log.lock().unwrap(), ["db"]);
    }

    #[test]
    fn hook_registered_after_quit_began_runs_at_once() {
        let lifecycle = Lifecycle::new();
        lifecycle.shutdown();
        let (log, hook) = recorder();

        lifecycle.on_shutdown(ShutdownStage::Encoders, hook("late encoder"));

        assert_eq!(*log.lock().unwrap(), ["late encoder"]);
    }

    #[test]
    fn mark_ready_after_quit_began_keeps_the_phase() {
        let lifecycle = Lifecycle::new();
        lifecycle.shutdown();
        lifecycle.mark_ready();
        assert_eq!(lifecycle.phase(), Phase::Stopped);
    }
}
