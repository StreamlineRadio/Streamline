//! How much all modules together may write to the log of the app. The files of the log have no limit,
//! so without this one a module could fill the disk.

use std::collections::HashMap;
use std::mem;
use std::sync::{Mutex, PoisonError};

use streamline_plugin_api::ModuleId;

use crate::allowance::Allowance;

/// Of one module, in all its instances: 1 MB at once, and then 2 MB a day. That is about 4,000 lines
/// at once, and one every 10 seconds after that.
const OF_MODULE: (u32, u32) = (1_000_000, 25);
/// Of all modules: 5 MB at once, and then 9 MB a day. So it takes more than one that writes too much
/// before the others lose any lines.
const OF_ALL: (u32, u32) = (5_000_000, 100);

pub(crate) struct LogBudget(Mutex<Budget>);

struct Budget {
    of_all: Allowance,
    /// Of every module that wrote anything since the app started.
    shares: HashMap<ModuleId, Share>,
}

struct Share {
    allowance: Allowance,
    /// In bytes, since the app started.
    written: u64,
    /// The log says it once. After that the count on the next line shows how many were left out.
    is_told_of_its_own: bool,
    is_told_of_all: bool,
}

impl Default for LogBudget {
    fn default() -> Self {
        LogBudget(Mutex::new(Budget {
            of_all: Allowance::new(OF_ALL.0, OF_ALL.1),
            shares: HashMap::new(),
        }))
    }
}

impl LogBudget {
    /// Whether a line of the module goes in the log. `bytes` is what it takes there.
    pub(crate) fn take(&self, module: &ModuleId, bytes: usize) -> bool {
        let mut budget = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Budget { of_all, shares } = &mut *budget;
        let bytes = u32::try_from(bytes).unwrap_or(u32::MAX);
        let share = shares.entry(module.clone()).or_insert_with(|| Share {
            allowance: Allowance::new(OF_MODULE.0, OF_MODULE.1),
            written: 0,
            is_told_of_its_own: false,
            is_told_of_all: false,
        });
        if !share.allowance.has(bytes) {
            if !mem::replace(&mut share.is_told_of_its_own, true) {
                tracing::warn!(%module, "a module writes too much to the log, so lines of it are left out");
            }
            return false;
        }
        if !of_all.take(bytes) {
            if !mem::replace(&mut share.is_told_of_all, true) {
                let most = shares.iter().max_by_key(|(_, share)| share.written);
                let most_from = most.map(|(module, _)| tracing::field::display(module));
                tracing::warn!(%module, most_from, "all modules together write too much to the log, so lines of this one are left out");
            }
            return false;
        }
        share.written += u64::from(bytes);
        share.allowance.take(bytes)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Write};
    use std::sync::Arc;

    use super::*;

    const LINE: usize = 10_000;

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl Write for Log {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// The lines that the log gets while `act` runs.
    fn logged_during(act: impl FnOnce()) -> Vec<String> {
        let log = Log::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, act);
        let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        log.lines().map(str::to_owned).collect()
    }

    /// How many of 150 lines go in.
    fn write_too_much(budget: &LogBudget, module: &str) -> usize {
        let module = module.parse().unwrap();
        (0..150).filter(|_| budget.take(&module, LINE)).count()
    }

    #[test]
    fn a_module_that_writes_too_much_leaves_the_others_their_lines() {
        let budget = LogBudget::default();

        let log = logged_during(|| {
            assert_eq!(write_too_much(&budget, "com.alice.floods"), 100);
            assert!(budget.take(&"com.bob.wall".parse().unwrap(), LINE));
        });

        assert_eq!(log.len(), 1, "{log:?}");
        assert!(log[0].contains("writes too much"), "{}", log[0]);
        assert!(log[0].contains("module=com.alice.floods"), "{}", log[0]);
    }

    #[test]
    fn when_all_write_too_much_the_log_says_who_wrote_the_most() {
        let budget = LogBudget::default();
        let floods = |number| format!("com.alice.floods-{number}");
        let little = "com.carol.little".parse().unwrap();
        // A warning that first comes on a thread without a log can be off for the other test too.
        logged_during(|| {
            for number in 1..=4 {
                write_too_much(&budget, &floods(number));
            }
            assert!(budget.take(&little, LINE));
            assert_eq!(write_too_much(&budget, "com.bob.wall"), 99);
        });

        let log = logged_during(|| {
            assert!(!budget.take(&little, LINE));
            assert!(!budget.take(&little, LINE));
        });

        assert_eq!(log.len(), 1, "{log:?}");
        assert!(log[0].contains("module=com.carol.little"), "{}", log[0]);
        assert!(log[0].contains("most_from=com.alice.floods-"), "{}", log[0]);
    }
}
