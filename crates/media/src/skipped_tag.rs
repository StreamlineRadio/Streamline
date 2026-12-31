//! Symphonia reads everything in the ID3v2 tags of a file into memory when it opens the file.
//! Nothing that plays or analyses a song needs them, so this takes the place of its reader for those
//! tags and passes over them, wherever Symphonia finds one.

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

const ID3V2: MetadataInfo = MetadataInfo {
    metadata: METADATA_ID_ID3V2,
    short_name: "id3v2",
    long_name: "ID3v2",
};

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
        &[ProbeMetadataData {
            spec: ProbeDataMatchSpec {
                extensions: &[],
                mime_types: &[],
                markers: &[b"ID3"],
            },
            info: ID3V2,
            anchors: Anchors::None,
        }]
    }
}

impl MetadataReader for SkippedTag<'_> {
    fn metadata_info(&self) -> &MetadataInfo {
        &ID3V2
    }

    fn read_all(&mut self) -> Result<MetadataBuffer> {
        let mut header = [0; HEADER_BYTES as usize];
        self.stream.read_buf_exact(&mut header)?;
        let Some(tag) = Id3v2Tag::from_header(0, header) else {
            return unsupported_error("an unknown ID3v2 version");
        };
        self.stream.ignore_bytes(tag.end() - HEADER_BYTES)?;
        if tag.may_have_footer() {
            if self.stream.read_triple_bytes()? == FOOTER_START {
                self.stream
                    .ignore_bytes(HEADER_BYTES - FOOTER_START.len() as u64)?;
            } else {
                self.stream
                    .seek_buffered_rel(-(FOOTER_START.len() as isize));
            }
        }
        Ok(MetadataBuffer {
            revision: MetadataBuilder::new(ID3V2).build(),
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
