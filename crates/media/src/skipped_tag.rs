//! Symphonia reads everything in the ID3v2 and APE tags of a file into memory when it opens the
//! file. Nothing that plays or analyses a song needs them, so this takes the place of its readers for
//! those tags and passes over them, wherever Symphonia finds one.

use std::io::Read;

use symphonia::core::errors::{Result, unsupported_error};
use symphonia::core::formats::probe::{
    Anchors, ProbeDataMatchSpec, ProbeMetadataData, ProbeableMetadata, Score, Scoreable,
};
use symphonia::core::io::{MediaSourceStream, ReadBytes, ScopedStream, SeekBuffered};
use symphonia::core::meta::well_known::METADATA_ID_ID3V2;
use symphonia::core::meta::{
    MetadataBuffer, MetadataBuilder, MetadataInfo, MetadataOptions, MetadataReader,
};

use crate::id3v2::{FOOTER_START, HEADER_BYTES, Id3v2Tag};

const SKIPPED: MetadataInfo = MetadataInfo {
    metadata: METADATA_ID_ID3V2,
    short_name: "skipped",
    long_name: "Skipped",
};

const APE_START: &[u8] = b"APETAGEX";
/// What an APE header has after its first [`HEADER_BYTES`].
const REST_OF_APE_HEADER_BYTES: usize = 22;

/// How far from the end of a file an APE tag can end: at the end, or before an ID3v1 tag.
const APE_ANCHORS: Anchors = Anchors::Supplemental(&[32, 32 + 128]);

pub(crate) struct SkippedTag<'s> {
    stream: MediaSourceStream<'s>,
}

impl Scoreable for SkippedTag<'_> {
    fn score(_stream: ScopedStream<&mut MediaSourceStream<'_>>) -> Result<Score> {
        Ok(Score::Supported(u8::MAX))
    }
}

impl ProbeableMetadata<'_> for SkippedTag<'_> {
    fn try_probe_new(
        stream: MediaSourceStream<'_>,
        _options: MetadataOptions,
    ) -> Result<Box<dyn MetadataReader + '_>> {
        Ok(Box::new(SkippedTag { stream }))
    }

    fn probe_data() -> &'static [ProbeMetadataData] {
        const ID3V2: ProbeMetadataData = skipped(&[b"ID3"], Anchors::None);
        const APE: ProbeMetadataData = skipped(&[APE_START], APE_ANCHORS);
        &[ID3V2, APE]
    }
}

const fn skipped(markers: &'static [&'static [u8]], anchors: Anchors) -> ProbeMetadataData {
    ProbeMetadataData {
        spec: ProbeDataMatchSpec {
            extensions: &[],
            mime_types: &[],
            markers,
        },
        info: SKIPPED,
        anchors,
    }
}

impl SkippedTag<'_> {
    /// Says whether there was a tag to skip.
    fn skip(&mut self) -> Result<bool> {
        let mut header = [0; HEADER_BYTES as usize];
        let read = self.stream.read(&mut header)?;
        if header.starts_with(APE_START) {
            self.skip_rest_of_ape_tag()?;
        } else if let Some(tag) = Id3v2Tag::from_header(0, header) {
            self.stream.ignore_bytes(tag.end() - HEADER_BYTES)?;
            if tag.may_have_footer() {
                self.skip_footer()?;
            }
        } else {
            self.stream.seek_buffered_rel(-(read as isize));
            return Ok(false);
        }
        Ok(true)
    }

    fn skip_footer(&mut self) -> Result<()> {
        if self.stream.read_triple_bytes()? == FOOTER_START {
            self.stream
                .ignore_bytes(HEADER_BYTES - FOOTER_START.len() as u64)?;
        } else {
            self.stream
                .seek_buffered_rel(-(FOOTER_START.len() as isize));
        }
        Ok(())
    }

    fn skip_rest_of_ape_tag(&mut self) -> Result<()> {
        const IS_HEADER: u8 = 0x20;
        let mut rest = [0; REST_OF_APE_HEADER_BYTES];
        self.stream.read_exact(&mut rest)?;
        let [_, _, s0, s1, s2, s3, _, _, _, _, _, _, _, flags, ..] = rest;
        // The same bytes are at the end of the tag, with nothing after them.
        if flags & IS_HEADER != 0 {
            let size = u32::from_le_bytes([s0, s1, s2, s3]);
            self.stream.ignore_bytes(u64::from(size))?;
        }
        Ok(())
    }
}

impl MetadataReader for SkippedTag<'_> {
    fn metadata_info(&self) -> &MetadataInfo {
        &SKIPPED
    }

    fn read_all(&mut self) -> Result<MetadataBuffer> {
        if !self.skip()? {
            return unsupported_error("an unknown ID3v2 version");
        }
        // In one go, because Symphonia keeps something for each time that it gets here.
        while self.skip()? {}
        Ok(MetadataBuffer {
            revision: MetadataBuilder::new(SKIPPED).build(),
            side_data: Vec::new(),
        })
    }

    fn into_inner<'s>(self: Box<Self>) -> MediaSourceStream<'s>
    where
        Self: 's,
    {
        self.stream
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn all_tags_in_a_row_are_skipped() {
        const HAS_FOOTER: u8 = 0x10;
        const IS_HEADER: u8 = 0x20;
        let id3v2 = |flags| [b"ID3\x04\0", [flags, 0, 0, 0, 5].as_slice(), b"frame"].concat();
        let ape = |size: u8, flags: u8| {
            let fields = [[0xD0, 7, 0, 0], [size, 0, 0, 0], [0; 4], [0, 0, 0, flags]];
            [APE_START, fields.as_flattened(), &[0; 8]].concat()
        };
        let tags = [
            id3v2(0),
            id3v2(HAS_FOOTER),
            id3v2(HAS_FOOTER),
            b"3DI\x04\0\x10\0\0\0\x05".to_vec(),
            // The size of an APE tag counts the header at its end.
            ape(36, IS_HEADER),
            b"item".to_vec(),
            ape(36, 0),
            id3v2(0),
        ]
        .concat();
        for rest in ["", "a", "the audio, which is longer than a header"] {
            let file = Cursor::new([&tags, rest.as_bytes()].concat());
            let stream = MediaSourceStream::new(Box::new(file), Default::default());
            let mut skipped = Box::new(SkippedTag { stream });

            skipped.read_all().unwrap();

            let mut left = String::new();
            skipped.into_inner().read_to_string(&mut left).unwrap();
            assert_eq!(left, rest);
        }
    }
}
