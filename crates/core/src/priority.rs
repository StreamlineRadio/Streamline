//! Thread priorities: what a thread asks the OS for, and what it got.
//!
//! A thread that asks for a priority other than normal reports the answer here, once, as it
//! starts. The answer is logged. A refusal never ends the thread: it keeps running at normal
//! priority, and a refused real-time request is counted for health.

use std::fmt::Display;
use std::sync::atomic::{AtomicU64, Ordering};

use thread_priority::{ThreadPriority, ThreadPriorityValue, set_current_thread_priority};

/// A crossplatform value that is "above normal" on each OS. On Windows, 60 to 79 is
/// `AboveNormal`. On macOS the value is the `SCHED_OTHER` priority itself, which only takes
/// 15 to 47 (normal is 31). On Linux, 60 is a nice value of -5, which needs the right to
/// lower it, so it is usually refused.
const ABOVE_NORMAL: u8 = if cfg!(target_os = "macos") { 40 } else { 60 };

static REALTIME_FALLBACKS: AtomicU64 = AtomicU64::new(0);

/// What a thread asks the OS for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    RealTime,
    AboveNormal,
    Lowest,
}

impl Priority {
    fn name(self) -> &'static str {
        match self {
            Self::RealTime => "real-time",
            Self::AboveNormal => "above-normal",
            Self::Lowest => "lowest",
        }
    }
}

/// How many threads asked for real-time priority and run at normal priority because the OS
/// refused. Health publishes it.
pub fn realtime_fallbacks() -> u64 {
    REALTIME_FALLBACKS.load(Ordering::Relaxed)
}

/// Counts a thread that was refused real-time priority, without a log line. For a thread that the
/// audio host starts: it hears the answer where it may not log.
pub fn count_refused_realtime() {
    REALTIME_FALLBACKS.fetch_add(1, Ordering::Relaxed);
}

/// Logs the OS's answer for the calling thread. Call it once per thread, from the thread
/// itself and never from a real-time loop: it logs.
pub fn report(thread_name: &str, priority: Priority, outcome: Result<(), impl Display>) {
    report_to(&REALTIME_FALLBACKS, thread_name, priority, outcome);
}

fn report_to(
    realtime_fallbacks: &AtomicU64,
    thread_name: &str,
    priority: Priority,
    outcome: Result<(), impl Display>,
) {
    let priority_name = priority.name();
    let Err(err) = outcome else {
        tracing::info!(thread = thread_name, "{priority_name} priority granted");
        return;
    };
    match priority {
        Priority::RealTime => {
            realtime_fallbacks.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(thread = thread_name, %err, "{priority_name} priority refused, running at normal priority");
        }
        // Linux refuses it unless the user may lower a nice value, so it is not a warning.
        Priority::AboveNormal => {
            tracing::info!(thread = thread_name, %err, "{priority_name} priority refused, running at normal priority");
        }
        Priority::Lowest => {
            tracing::warn!(thread = thread_name, %err, "{priority_name} priority refused, running at normal priority");
        }
    }
}

/// Asks the OS for a priority above normal for the calling thread, and reports the answer.
pub fn raise_above_normal(thread_name: &str) {
    let priority = ThreadPriorityValue::try_from(ABOVE_NORMAL)
        .expect("above normal is a valid crossplatform priority");
    report(
        thread_name,
        Priority::AboveNormal,
        set_current_thread_priority(ThreadPriority::Crossplatform(priority)),
    );
}

/// Asks the OS for the lowest priority for the calling thread, and reports the answer.
pub fn lower_to_lowest(thread_name: &str) {
    report(
        thread_name,
        Priority::Lowest,
        set_current_thread_priority(ThreadPriority::Min),
    );
}

/// Like [`lower_to_lowest`], for a thread that lives for one small job. There can be thousands, so
/// they don't report the answer.
pub fn lower_short_thread() {
    let _ = set_current_thread_priority(ThreadPriority::Min);
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::thread;

    fn logged_by_a_new_thread(
        priority: Priority,
        outcome: Result<(), &'static str>,
        fallbacks: &AtomicU64,
    ) -> Vec<captured::Logged> {
        captured::install();
        thread::scope(|scope| {
            scope
                .spawn(|| {
                    report_to(fallbacks, "test-thread", priority, outcome);
                    captured::logged_by(thread::current().id())
                })
                .join()
                .unwrap()
        })
    }

    #[test]
    fn a_granted_priority_is_logged_once_and_counts_nothing() {
        let fallbacks = AtomicU64::new(0);

        let logged = logged_by_a_new_thread(Priority::RealTime, Ok(()), &fallbacks);

        assert_eq!(logged.len(), 1, "{logged:?}");
        assert_eq!(logged[0].level, tracing::Level::INFO);
        assert!(logged[0].text.starts_with("real-time priority granted"));
        assert!(logged[0].text.contains("test-thread"));
        assert_eq!(fallbacks.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_refused_realtime_priority_is_logged_once_as_a_warning_and_counted() {
        let fallbacks = AtomicU64::new(0);

        let logged = logged_by_a_new_thread(Priority::RealTime, Err("no rtkit"), &fallbacks);

        assert_eq!(logged.len(), 1, "{logged:?}");
        assert_eq!(logged[0].level, tracing::Level::WARN);
        assert!(logged[0].text.contains("real-time priority refused"));
        assert!(logged[0].text.contains("no rtkit"));
        assert_eq!(fallbacks.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_refused_priority_below_realtime_is_logged_and_not_counted() {
        let fallbacks = AtomicU64::new(0);

        for priority in [Priority::AboveNormal, Priority::Lowest] {
            let logged = logged_by_a_new_thread(priority, Err("not allowed"), &fallbacks);
            assert_eq!(logged.len(), 1, "{logged:?}");
            assert!(logged[0].text.contains("refused"), "{logged:?}");
        }

        assert_eq!(fallbacks.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn raising_the_priority_never_ends_the_thread_and_reports_once() {
        captured::install();
        let logged = thread::spawn(|| {
            raise_above_normal("test-thread");
            captured::logged_by(thread::current().id())
        })
        .join()
        .unwrap();

        // Granted or refused depends on the machine: either way the thread goes on.
        assert_eq!(logged.len(), 1, "{logged:?}");
    }

    #[test]
    fn lowering_the_priority_never_ends_the_thread_and_reports_once() {
        captured::install();
        let logged = thread::spawn(|| {
            lower_to_lowest("test-thread");
            captured::logged_by(thread::current().id())
        })
        .join()
        .unwrap();

        assert_eq!(logged.len(), 1, "{logged:?}");
    }
}

#[cfg(test)]
pub(crate) mod captured {
    //! Collects what the threads of a test log, to check what a thread reports.

    use std::fmt::{self, Write as _};
    use std::sync::{Mutex, Once, PoisonError};
    use std::thread::ThreadId;

    use tracing::field::{Field, Visit};
    use tracing::{Event, Level, Subscriber};
    use tracing_subscriber::layer::{Context, SubscriberExt};
    use tracing_subscriber::{Layer, registry};

    #[derive(Debug)]
    pub(crate) struct Logged {
        pub level: Level,
        /// The message, then the fields as `name=value`.
        pub text: String,
    }

    static LOGGED: Mutex<Vec<(ThreadId, Logged)>> = Mutex::new(Vec::new());

    struct Capture;

    struct Fields<'a>(&'a mut String);

    impl Visit for Fields<'_> {
        fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
            if field.name() == "message" {
                let _ = write!(self.0, "{value:?}");
            } else {
                let _ = write!(self.0, " {}={value:?}", field.name());
            }
        }
    }

    impl<S: Subscriber> Layer<S> for Capture {
        fn on_event(&self, event: &Event<'_>, _context: Context<'_, S>) {
            let mut text = String::new();
            event.record(&mut Fields(&mut text));
            LOGGED.lock().unwrap_or_else(PoisonError::into_inner).push((
                std::thread::current().id(),
                Logged {
                    level: *event.metadata().level(),
                    text,
                },
            ));
        }
    }

    /// Call it before the threads under test start. Every thread of the test binary then logs
    /// into the same list, so ask for the thread you started with [`logged_by`].
    pub(crate) fn install() {
        static INSTALLED: Once = Once::new();
        INSTALLED.call_once(|| {
            tracing::subscriber::set_global_default(registry().with(Capture))
                .expect("no other test sets a global subscriber");
        });
    }

    /// What `thread_id` logged since the last call, taken out of the list.
    pub(crate) fn logged_by(thread_id: ThreadId) -> Vec<Logged> {
        let mut logged = LOGGED.lock().unwrap_or_else(PoisonError::into_inner);
        let (of_thread, others): (Vec<_>, Vec<_>) = std::mem::take(&mut *logged)
            .into_iter()
            .partition(|(logged_by, _)| *logged_by == thread_id);
        *logged = others;
        of_thread.into_iter().map(|(_, entry)| entry).collect()
    }
}
