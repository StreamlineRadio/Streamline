//! What a module writes to the log of the app, with `streamline:host/log` and with what it prints.
//!
//! The text is a field of the line, in quotes and with its line breaks and quotes written out. So
//! whatever is in there, it can't look like the line of another module or like one of the app.

use std::mem;

use streamline_core::logging::redact;
use streamline_plugin_api::ModuleId;
use wasmtime::component::Linker;

use crate::allowance::Allowance;
use crate::host_api::streamline::host::log::Level;
use crate::logic::InstanceState;

const LOG: &str = "streamline:host/log@1.0.0";

/// Of one line, in characters.
pub(crate) const MAX_TEXT: usize = 1_000;
const LINES_AT_ONCE: u32 = 100;
/// The most that waits of what a module prints, in bytes.
const MAX_PRINTED: usize = 4_000;

pub(crate) fn link(linker: &mut Linker<InstanceState>) -> wasmtime::Result<()> {
    linker
        .instance(LOG)?
        .func_wrap("write", |mut store, (level, text): (Level, String)| {
            store.data_mut().log.write(level, &text);
            Ok(())
        })
}

/// The log of one instance.
pub(crate) struct ModuleLog {
    module: ModuleId,
    instance: String,
    allowance: Allowance,
    /// Since the last line that got in.
    left_out: u32,
    /// What it printed in this call. When the call crashes, this says why: the text of a panic is what
    /// a module prints last.
    printed: Vec<u8>,
}

impl ModuleLog {
    pub(crate) fn new(module: ModuleId, instance: String) -> Self {
        ModuleLog {
            module,
            instance,
            allowance: Allowance::new(LINES_AT_ONCE),
            left_out: 0,
            printed: Vec::new(),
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
            if self.printed.len() + part.len() > MAX_PRINTED {
                let last_line = self.printed.iter().rposition(|byte| *byte == b'\n');
                let last_line = self.printed.split_off(last_line.map_or(0, |end| end + 1));
                self.write_printed();
                self.printed = last_line;
            }
            let room = MAX_PRINTED.saturating_sub(self.printed.len());
            self.printed.extend(part.iter().take(room));
            if part.len() > room && part.ends_with(b"\n") {
                self.printed.push(b'\n');
            }
        }
    }

    /// Every line that was printed becomes one in the log.
    pub(crate) fn write_printed(&mut self) {
        let printed = mem::take(&mut self.printed);
        for line in String::from_utf8_lossy(&printed).lines() {
            if !line.trim().is_empty() {
                self.write_line(Level::Info, line);
            }
        }
    }

    /// What was printed last, for the report of a crash.
    pub(crate) fn take_printed(&mut self) -> Option<String> {
        let printed = mem::take(&mut self.printed);
        let printed = String::from_utf8_lossy(&printed);
        let printed = printed.trim();
        (!printed.is_empty()).then(|| redact(printed).into_owned())
    }

    fn write_line(&mut self, level: Level, text: &str) {
        // One that nobody sees doesn't count.
        if matches!(level, Level::Debug) && !tracing::enabled!(tracing::Level::DEBUG) {
            return;
        }
        let ModuleLog {
            module,
            instance,
            allowance,
            left_out,
            ..
        } = self;
        if !allowance.take() {
            if *left_out == 0 {
                tracing::warn!(%module, instance, "a module logs too much, so lines are left out");
            }
            *left_out = left_out.saturating_add(1);
            return;
        }
        let left_out = Some(mem::take(left_out)).filter(|lines| *lines > 0);
        let text = &*shortened(text);
        match level {
            Level::Error => tracing::error!(%module, instance, text, left_out, "a module says"),
            Level::Warn => tracing::warn!(%module, instance, text, left_out, "a module says"),
            Level::Info => tracing::info!(%module, instance, text, left_out, "a module says"),
            Level::Debug => tracing::debug!(%module, instance, text, left_out, "a module says"),
        }
    }
}

/// The first [`MAX_TEXT`] characters. A secret is masked first, because the half of one that is left
/// after the cut would no longer be recognized. Any password is far shorter than what is looked at.
fn shortened(text: &str) -> String {
    let looked_at = first_characters(text, 4 * MAX_TEXT);
    first_characters(&redact(looked_at), MAX_TEXT).to_owned()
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
