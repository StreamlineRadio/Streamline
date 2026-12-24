//! Text that a module had a hand in.

use std::fmt::Display;

/// More than wasmtime says about a crash in a module with names of the usual length.
const MAX_LENGTH: usize = 4_000;

/// Makes text fit for the log and the screen. A module chooses the names of its functions and of
/// what it imports, and they end up in what wasmtime says. They can be 100 KB long, and have line
/// breaks or characters in them that make the rest look different.
pub(crate) fn one_line(text: impl Display) -> String {
    let mut line = String::new();
    for char in text.to_string().chars().take(MAX_LENGTH) {
        match char {
            '"' | '\'' => line.push(char),
            _ => line.extend(char.escape_debug()),
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_text_stays_as_it_is() {
        let text = "the \"café\" isn't there: 日本 & <b>";

        assert_eq!(one_line(text), text);
    }

    #[test]
    fn what_would_change_the_line_is_written_out() {
        assert_eq!(
            one_line("a\nb\r\u{1b}[31m\u{202e}c"),
            r"a\nb\r\u{1b}[31m\u{202e}c"
        );
    }

    #[test]
    fn long_text_is_cut() {
        assert_eq!(one_line("é".repeat(100_000)), "é".repeat(MAX_LENGTH));
    }
}
