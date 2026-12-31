//! A Shoutcast server skips the titles that it takes for a placeholder or a mistake. It goes on
//! showing the last one, or none over Ultravox. An invisible space gets them through.
//!
//! `docs/adr/0007-ultravox.md` says how the titles that the DNAS 2.6 skips were found.

use streamline_encode::MAX_TAG_CHARS;

/// A no-break space. The server takes away an ordinary one. Players show this one as a space or
/// leave it out, most fonts have it, and it is the only other space in Latin-1.
const INVISIBLE_SPACE: &str = "\u{A0}";

/// The server compares without looking at capitals.
const SKIPPED_TITLES: [&str; 7] = [
    "-",
    "auto dj",
    "demo",
    "line input",
    "preview",
    "test",
    "unknown",
];
const SKIPPED_STARTS: [&str; 9] = [
    "- ",
    "artist - ",
    "line-in ",
    "new artist ",
    "no artist ",
    "stream ",
    "track ",
    "track0",
    "track1",
];
/// All ASCII marks but `#`, `&`, `-`, `<`, `=`, `>`, `@`, `\`, `]` and `|`.
const SKIPPED_MARKS: &str = "!\"$%'()*+,./:;?[^_`{}~";
/// The server skips a title with one of these anywhere in it: what is before a space, and after it.
/// There are a few more, like `<script`, but a title with HTML in it is no title.
const SKIPPED_ANYWHERE: [(&str, &str); 3] =
    [("%]", ""), ("invalid", "resource"), ("radio", "online")];

/// Whether the server takes this title only with an invisible space in front. The line has no space
/// around it.
pub(crate) fn is_skipped(line: &str) -> bool {
    let line = line.to_ascii_lowercase();
    line.starts_with(|first| SKIPPED_MARKS.contains(first))
        || SKIPPED_TITLES.contains(&line.as_str())
        || SKIPPED_STARTS.iter().any(|start| line.starts_with(start))
}

/// The space counts in the longest text that goes out.
pub(crate) fn with_space_in_front(text: &str) -> String {
    format!("{INVISIBLE_SPACE}{text}")
        .chars()
        .take(MAX_TAG_CHARS)
        .collect()
}

/// The same for an artist that the server puts a space and the title behind.
pub(crate) fn with_space_behind(text: &str) -> String {
    let mut text: String = text.chars().take(MAX_TAG_CHARS - 1).collect();
    text.push_str(INVISIBLE_SPACE);
    text
}

/// Against [`SKIPPED_ANYWHERE`] a space in front doesn't help. So the invisible space takes the place
/// of the ordinary one in it.
pub(crate) fn with_skipped_parts_split(text: &str) -> String {
    let lowercase = text.to_ascii_lowercase();
    let mut split = text.to_owned();
    for (at, _) in text.rmatch_indices(' ') {
        let (before, after) = (&lowercase[..at], &lowercase[at + 1..]);
        if SKIPPED_ANYWHERE
            .iter()
            .any(|(start, end)| before.ends_with(start) && after.starts_with(end))
        {
            split.replace_range(at..=at, INVISIBLE_SPACE);
        }
    }
    split
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All of these went to the DNAS 2.6, over both protocols.
    #[test]
    fn the_titles_that_the_server_skips() {
        for line in [
            "Unknown",
            "UNKNOWN",
            "test",
            "Demo",
            "Preview",
            "Auto DJ",
            "Line Input",
            "Track 1",
            "track 12",
            "Track 1 - Song",
            "Track Of The Day",
            "Track01.mp3",
            "TRACK1",
            "Artist - Song",
            "ARTIST - 1",
            "New Artist - New Title",
            "New Artist 1",
            "No Artist - No Title",
            "Stream Title",
            "Stream of Passion - Haunted",
            "Line-In (Card)",
            "-",
            "- Song",
        ] {
            assert!(is_skipped(line), "{line:?}");
        }
        for mark in "!\"$%'()*+,./:;?[^_`{}~".chars() {
            for line in [format!("{mark}"), format!("{mark}Song - x")] {
                assert!(is_skipped(&line), "{line:?}");
            }
        }
    }

    #[test]
    fn the_titles_that_the_server_takes() {
        for line in [
            "",
            "Band - Song",
            "Band - Track 1",
            "Band - Unknown",
            "Band - (Song)",
            "Unknown Artist",
            "Unknown Pleasures - Disorder",
            "Unknown.",
            "Testament - Song",
            "test 1",
            "Demo 1",
            "Previews",
            "Track",
            "Track2",
            "Track-1",
            "Track\u{A0}1",
            "Tracks of My Tears",
            "The Track 1",
            "Artist",
            "Artist -",
            "Artist-Song",
            "Artists - Song",
            "New Artist",
            "New Artists - Song",
            "No Artist",
            "Stream",
            "Streams 1",
            "Line-In",
            "Line In 1",
            "Line Input 1",
            "AutoDJ",
            "Auto DJ Show",
            "-Song",
            "--",
            "1",
            "1999 - Song",
            "\u{E9}Song",
            "\u{AB}Song\u{BB}",
            "\u{2019}Til Tuesday",
            "\u{A0}(Song)",
            "\u{1F3B5}",
            "日本",
        ] {
            assert!(!is_skipped(line), "{line:?}");
        }
        for mark in "#&<=>@\\]|".chars() {
            for line in [format!("{mark}"), format!("{mark} Song")] {
                assert!(!is_skipped(&line), "{line:?}");
            }
        }
    }

    #[test]
    fn the_space_counts_in_the_longest_title() {
        assert_eq!(with_space_in_front("(Song)"), "\u{A0}(Song)");
        assert_eq!(
            with_space_in_front(&"(".repeat(255)),
            format!("\u{A0}{}", "(".repeat(255))
        );
        assert_eq!(
            with_space_in_front(&"(".repeat(256)),
            format!("\u{A0}{}", "(".repeat(255))
        );
    }

    #[test]
    fn a_part_that_is_skipped_anywhere_gets_the_invisible_space_in_the_middle() {
        for (text, expected) in [
            ("Radio Online", "Radio\u{A0}Online"),
            (
                "\u{E9} RADIO ONLINE, webradio online24 \u{E9}",
                "\u{E9} RADIO\u{A0}ONLINE, webradio\u{A0}online24 \u{E9}",
            ),
            ("[50%] Song [100%]", "[50%]\u{A0}Song [100%]"),
            ("Invalid Resource", "Invalid\u{A0}Resource"),
        ] {
            assert_eq!(with_skipped_parts_split(text), expected);
        }
        for text in ["", "Radio  Online", "Radio On Line", "50% ] x", "50%) x"] {
            assert_eq!(with_skipped_parts_split(text), text);
        }
    }
}
