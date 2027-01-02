//! What a module writes to the log of the app, with `streamline:host/log` and with what it prints.
//!
//! The text is a field of the line, in quotes and with its line breaks and quotes written out. So
//! whatever is in there, it can't look like the line of another module or like one of the app.

use std::fmt::Display;
use std::mem;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use streamline_core::logging::redact;
use streamline_plugin_api::ModuleId;
use wasmtime::component::Linker;

use crate::allowance::Allowance;
use crate::host_api::streamline::host::log::Level;
use crate::log_budget::LogBudget;
use crate::logic::InstanceState;
use crate::one_line::one_line;

const LOG: &str = "streamline:host/log@1.0.0";

/// Of one line, in characters.
pub(crate) const MAX_TEXT: usize = 1_000;
const LINES_AT_ONCE: u32 = 100;
/// What a line has next to its text and the ids: the time, the level and the names of the fields.
const REST_OF_LINE: usize = 130;
/// No password has more bytes than this.
const MAX_SECRET: usize = 1_000;
/// The most that waits of what a module prints, in bytes.
const MAX_PRINTED: usize = 4_000;
/// What a printed line ends with that was longer than that.
const CUT_OFF: &[u8] = b"[cut off]";

pub(crate) fn link(linker: &mut Linker<InstanceState>) -> wasmtime::Result<()> {
    linker
        .instance(LOG)?
        .func_wrap("write", |store, (level, text): (Level, String)| {
            store.data().log().write(level, &text);
            Ok(())
        })
}

/// The log of one instance, or of a copy of it that does background work.
pub(crate) struct ModuleLog {
    module: ModuleId,
    instance: String,
    /// Shared with all other instances.
    budget: Arc<LogBudget>,
    said: Arc<Mutex<Said>>,
    /// What it printed in this call. When the call crashes, this says why: the text of a panic is what
    /// a module prints last.
    printed: Vec<u8>,
    /// What [`write_printed_lines`](Self::write_printed_lines) wrote last.
    printed_before: Vec<u8>,
    /// The line that it is printing was too long, so the rest of it is left out.
    is_cut_off: bool,
}

/// What an instance and its background work have together.
struct Said {
    allowance: Allowance,
    /// Since the last line that got in.
    left_out: u32,
    /// What the log already said about this instance.
    warnings: Vec<&'static str>,
}

impl ModuleLog {
    pub(crate) fn new(module: ModuleId, instance: String, budget: Arc<LogBudget>) -> Self {
        ModuleLog {
            module,
            instance,
            budget,
            said: Arc::new(Mutex::new(Said {
                allowance: Allowance::new(LINES_AT_ONCE, 1),
                left_out: 0,
                warnings: Vec::new(),
            })),
            printed: Vec::new(),
            printed_before: Vec::new(),
            is_cut_off: false,
        }
    }

    pub(crate) fn for_background_work(&self) -> Self {
        ModuleLog {
            module: self.module.clone(),
            instance: self.instance.clone(),
            budget: Arc::clone(&self.budget),
            said: Arc::clone(&self.said),
            printed: Vec::new(),
            printed_before: Vec::new(),
            is_cut_off: false,
        }
    }

    fn said(&self) -> MutexGuard<'_, Said> {
        self.said.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Says what the module does wrong. Only the first time, because the limits on what it says
    /// itself don't count here, and it can go wrong as often as it likes.
    pub(crate) fn warn_once(&self, warning: &'static str) {
        self.warn(warning, None);
    }

    /// The same for something that isn't up to the module.
    pub(crate) fn warn_once_because(&self, warning: &'static str, reason: impl Display) {
        self.warn(warning, Some(one_line(reason)));
    }

    fn warn(&self, warning: &'static str, reason: Option<String>) {
        let warnings = &mut self.said().warnings;
        if !warnings.contains(&warning) {
            warnings.push(warning);
            tracing::warn!(module = %self.module, instance = self.instance, reason, "{warning}");
        }
    }

    fn write(&mut self, level: Level, text: &str) {
        self.write_printed();
        self.write_line(level, text);
    }

    /// Keeps what the module prints until the call is over or it writes something else. A line that is
    /// longer than what may wait loses its end.
    pub(crate) fn print(&mut self, bytes: &[u8]) {
        for part in bytes.split_inclusive(|byte| *byte == b'\n') {
            if !self.is_cut_off {
                self.print_part(part.strip_suffix(b"\n").unwrap_or(part));
            }
            if part.ends_with(b"\n") {
                self.printed.push(b'\n');
                self.is_cut_off = false;
            }
        }
    }

    /// `part` has no line break.
    fn print_part(&mut self, part: &[u8]) {
        if self.printed.len() + part.len() > MAX_PRINTED {
            let last_line = self.printed.iter().rposition(|byte| *byte == b'\n');
            let last_line = self.printed.split_off(last_line.map_or(0, |end| end + 1));
            self.write_printed();
            self.printed = last_line;
        }
        let room = MAX_PRINTED.saturating_sub(self.printed.len());
        self.printed.extend(part.iter().take(room));
        if part.len() > room {
            self.printed.truncate(before_the_last_word(&self.printed));
            self.printed.extend(CUT_OFF);
            self.is_cut_off = true;
        }
    }

    /// Every line that was printed becomes one in the log.
    pub(crate) fn write_printed(&mut self) {
        let printed = mem::take(&mut self.printed);
        self.write_lines(&printed);
    }

    /// For background work, which can go on for hours. It may have crashed just after this, so the
    /// report still gets these lines.
    pub(crate) fn write_printed_lines(&mut self) {
        let Some(end) = self.printed.iter().rposition(|byte| *byte == b'\n') else {
            return;
        };
        let last_line = self.printed.split_off(end + 1);
        self.printed_before = mem::replace(&mut self.printed, last_line);
        self.write_lines(&self.printed_before);
    }

    fn write_lines(&self, printed: &[u8]) {
        for line in String::from_utf8_lossy(printed).lines() {
            if !line.trim().is_empty() {
                self.write_line(Level::Info, line);
            }
        }
    }

    /// What was printed last, for the report of a crash.
    pub(crate) fn take_printed(&mut self) -> Option<String> {
        let mut printed = mem::take(&mut self.printed_before);
        printed.append(&mut self.printed);
        let printed = String::from_utf8_lossy(&printed);
        let printed = printed.trim();
        (!printed.is_empty()).then(|| redact(printed).into_owned())
    }

    fn write_line(&self, level: Level, text: &str) {
        // One that nobody sees doesn't count.
        if matches!(level, Level::Debug) && !tracing::enabled!(tracing::Level::DEBUG) {
            return;
        }
        if !self.said().allowance.take(1) {
            self.warn_once("a module logs too much, so lines are left out");
            self.leave_out();
            return;
        }
        let text = &*shortened(text);
        // The log has it in quotes, where one character can take ten.
        let bytes = format!("{text:?}").len() + REST_OF_LINE;
        let bytes = bytes + self.module.as_str().len() + self.instance.len();
        if !self.budget.take(&self.module, bytes) {
            self.leave_out();
            return;
        }
        let left_out = Some(mem::take(&mut self.said().left_out)).filter(|lines| *lines > 0);
        let ModuleLog {
            module, instance, ..
        } = self;
        match level {
            Level::Error => tracing::error!(%module, instance, text, left_out, "a module says"),
            Level::Warn => tracing::warn!(%module, instance, text, left_out, "a module says"),
            Level::Info => tracing::info!(%module, instance, text, left_out, "a module says"),
            Level::Debug => tracing::debug!(%module, instance, text, left_out, "a module says"),
        }
    }

    fn leave_out(&self) {
        let left_out = &mut self.said().left_out;
        *left_out = left_out.saturating_add(1);
    }
}

/// The first [`MAX_TEXT`] characters. A secret is masked first, because the half of one that is left
/// after the cut would no longer be recognized.
fn shortened(text: &str) -> String {
    let mut looked_at = first_characters(text, 4 * MAX_TEXT);
    if looked_at.len() < text.len() {
        let end = before_the_last_word(looked_at.as_bytes());
        looked_at = &looked_at[..looked_at.floor_char_boundary(end)];
    }
    first_characters(&redact(looked_at), MAX_TEXT).to_owned()
}

/// Where the last word of a text starts that is cut off, because it may be half a secret. Of a word
/// that is longer than any secret only the end counts.
fn before_the_last_word(text: &[u8]) -> usize {
    let word = text.iter().rposition(u8::is_ascii_whitespace);
    let word = word.map_or(0, |space| space + 1);
    word.max(text.len().saturating_sub(MAX_SECRET))
}

/// Never cuts a character in two.
pub(crate) fn first_characters(text: &str, count: usize) -> &str {
    text.char_indices()
        .nth(count)
        .map_or(text, |(end, _)| &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn printed(texts: &[&str]) -> String {
        let module = "com.alice.jingles".parse().unwrap();
        let mut log = ModuleLog::new(module, "a".to_owned(), Arc::default());
        for text in texts {
            log.print(text.as_bytes());
        }
        log.take_printed().unwrap()
    }

    #[test]
    fn a_secret_that_is_half_printed_is_left_out() {
        let before = "é ".repeat(MAX_PRINTED / 3 - 10);
        let secret = "p".repeat(200);

        for texts in [
            vec![format!(
                "{before}https://dj:{secret}@radio.example/ and so on\nnext"
            )],
            // Whatever comes in parts is one line too.
            vec![
                before.clone(),
                "https://dj:".to_owned(),
                secret.clone(),
                format!("{secret}@radio.example/ and "),
                "so on\nnext".to_owned(),
            ],
        ] {
            let texts: Vec<_> = texts.iter().map(String::as_str).collect();
            let printed = printed(&texts);

            assert_eq!(printed, format!("{before}[cut off]\nnext"));
        }
    }

    #[test]
    fn a_word_that_is_longer_than_any_secret_only_loses_its_end() {
        let printed = printed(&[&"x".repeat(10_000)]);

        assert_eq!(printed, format!("{}[cut off]", "x".repeat(3_000)));
    }

    #[test]
    fn a_secret_that_is_half_looked_at_is_left_out() {
        let masked = format!("https://dj:{}@radio.example/ ", "s".repeat(3_900));
        let text = format!("{masked}https://dj:{}@radio.example/", "p".repeat(200));

        assert!(!shortened(&text).contains("pp"), "{}", shortened(&text));
    }

    /// The text of a panic can be in the log just before the crash is known.
    #[test]
    fn the_report_of_a_crash_has_the_lines_that_were_written_last() {
        let module = "com.alice.jingles".parse().unwrap();
        let mut log = ModuleLog::new(module, "a".to_owned(), Arc::default());

        for text in ["earlier\n", "panicked\nno more", " jingles"] {
            log.print(text.as_bytes());
            log.write_printed_lines();
        }

        assert_eq!(log.take_printed().unwrap(), "panicked\nno more jingles");
        assert_eq!(log.take_printed(), None);
    }

    /// The log masks passwords too, but only finds a whole one.
    #[test]
    fn a_secret_that_the_cut_goes_through_stays_a_secret() {
        let before = "é".repeat(MAX_TEXT - 40);
        let text = format!("{before} https://dj:{}@radio.example/", "p".repeat(200));

        let shortened = shortened(&text);

        assert!(shortened.starts_with(&before));
        assert!(!shortened.contains("ppp"), "{shortened}");
        assert!(shortened.chars().count() <= MAX_TEXT);
    }
}
