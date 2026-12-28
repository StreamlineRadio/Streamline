//! What the Opus and the Vorbis encoder share: both write Ogg.

/// The content type of the streams from [`crate::OpusCodec`] and [`crate::VorbisCodec`]. Icecast
/// has to get it with the stream: it then keeps the header pages, and sends them first to a
/// listener that joins later.
pub const OGG_CONTENT_TYPE: &str = "audio/ogg";

/// What a logical Ogg stream says about its audio, in its comment header. Players show it. It
/// can't change on the way: that takes a new logical stream, see
/// [`Codec::start_stream`](crate::Codec::start_stream).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamTags {
    pub title: Option<String>,
    pub artist: Option<String>,
}

impl StreamTags {
    /// The one line that a stream without tags of its own has for them, like MP3: "Artist - Title",
    /// or what there is of the two. Cleaned and cut like [`tag_text`] does.
    pub fn line(&self) -> String {
        let [artist, title] =
            [&self.artist, &self.title].map(|tag| tag_text(tag.as_deref().unwrap_or_default()));
        let separator = if artist.is_empty() || title.is_empty() {
            ""
        } else {
            " - "
        };
        tag_text(&format!("{artist}{separator}{title}"))
    }

    /// The names and values of the comments. A tag without text gets none.
    pub(crate) fn comments(&self) -> impl Iterator<Item = (&'static str, String)> {
        [("TITLE", &self.title), ("ARTIST", &self.artist)]
            .into_iter()
            .map(|(name, value)| (name, tag_text(value.as_deref().unwrap_or_default())))
            .filter(|(_, value)| !value.is_empty())
    }
}

/// The most characters of a tag. In a title request to Icecast a character takes up to 12 bytes,
/// and Icecast drops a request of 4096 bytes or more. In an Ogg stream the tags have to stay far
/// smaller than the ring to the sink, which drops a chunk that doesn't fit.
const MAX_TAG_CHARS: usize = 256;

/// A title or an artist as listeners get it: no control characters, no space around it, at most 256
/// characters.
pub fn tag_text(text: &str) -> String {
    let one_line: String = text
        .chars()
        .filter(|character| !character.is_control())
        .collect();
    one_line.trim().chars().take(MAX_TAG_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_has_no_control_characters_or_surrounding_space() {
        assert_eq!(tag_text(" \tArtist - Title\r\n"), "Artist - Title");
        assert_eq!(tag_text("A\u{0}B\u{7f}C\u{85}D"), "ABCD");
        assert_eq!(tag_text("  \r\n"), "");
    }

    #[test]
    fn a_line_has_the_artist_and_the_title_or_the_one_that_is_there() {
        for (artist, title, line) in [
            (
                Some(" The Artist\n"),
                Some("A Title"),
                "The Artist - A Title",
            ),
            (None, Some("Artist - Title"), "Artist - Title"),
            (Some("\t"), Some("Title"), "Title"),
            (Some("Artist"), Some(" "), "Artist"),
            (None, None, ""),
        ] {
            let tags = StreamTags {
                artist: artist.map(str::to_owned),
                title: title.map(str::to_owned),
            };
            assert_eq!(tags.line(), line);
        }
    }

    #[test]
    fn a_line_is_cut_at_256_characters() {
        let tags = StreamTags {
            artist: Some("a".repeat(300)),
            title: Some("t".repeat(300)),
        };
        assert_eq!(tags.line(), "a".repeat(256));
    }

    #[test]
    fn a_tag_is_cut_at_256_characters() {
        assert_eq!(tag_text(&"é".repeat(300)), "é".repeat(256));
        assert_eq!(tag_text(&"a".repeat(256)), "a".repeat(256));
    }
}
