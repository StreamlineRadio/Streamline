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
    /// The names and values of the comments. Without NUL characters, because libvorbis takes C
    /// strings and `vorbis_rs` refuses one with a NUL inside.
    pub(crate) fn comments(&self) -> impl Iterator<Item = (&'static str, String)> {
        [("TITLE", &self.title), ("ARTIST", &self.artist)]
            .into_iter()
            .filter_map(|(name, value)| Some((name, value.as_ref()?.replace('\0', ""))))
    }
}
