//! The texts of the plugin in the language of the app, `streamline:host/language`.

use std::fmt::{Display, Write};

use crate::bindings::streamline::host::language as host;

/// The text with this key, in the language of the app. It comes from `ui/messages/<language>.json` in
/// the package, the files that `hostApi.text` of the page uses too:
///
/// ```ignore
/// // "songsPlayed": "{count} songs played so far."
/// let message = text("songsPlayed", &[("count", &self.songs_played)]);
/// ```
///
/// A `{name}` becomes the value with that name, and one without a value stays as it is. A text that
/// the file doesn't have is in English, and when `en.json` doesn't have it either you get the key.
pub fn text(key: &str, values: &[(&str, &dyn Display)]) -> String {
    match host::text(key) {
        Some(text) => fill(&text, values),
        None => fill(key, values),
    }
}

/// Does what the page does with `/\{([^{}]+)\}/g`: a place is the shortest one, with no braces in it.
fn fill(text: &str, values: &[(&str, &dyn Display)]) -> String {
    let mut filled = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('}') {
        let place = before.rsplit_once('{').and_then(|(start, name)| {
            let (_, value) = values.iter().find(|(known, _)| *known == name)?;
            Some((start, value))
        });
        match place {
            Some((start, value)) => {
                filled.push_str(start);
                write!(filled, "{value}").expect("a String takes all of it");
            }
            None => {
                filled.push_str(before);
                filled.push('}');
            }
        }
        rest = after;
    }
    filled + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_values_come_in_their_places_as_they_are() {
        let text = "{count} jingles in {folder}";

        assert_eq!(
            fill(text, &[("count", &3), ("folder", &"<b>$&{count}</b>")]),
            "3 jingles in <b>$&{count}</b>"
        );
        assert_eq!(fill(text, &[("count", &0)]), "0 jingles in {folder}");
        assert_eq!(fill(text, &[]), text);
    }

    #[test]
    fn only_a_name_between_braces_is_a_place() {
        let values: &[(&str, &dyn Display)] = &[("count", &3)];

        for (text, filled) in [
            ("{{count}}", "{3}"),
            ("{a {count} b}", "{a 3 b}"),
            ("} {count", "} {count"),
            ("{} { count } {Count}", "{} { count } {Count}"),
            ("{count}{count}", "33"),
            ("", ""),
        ] {
            assert_eq!(fill(text, values), filled, "{text}");
        }
    }
}
