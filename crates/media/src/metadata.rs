use std::io::{self, BufReader, Read, Seek};
use std::path::Path;
use std::sync::Arc;

use lofty::config::{ParseOptions, ParsingMode};
use lofty::file::{AudioFile, FileType, TaggedFile, TaggedFileExt};
use lofty::mp4::{Mp4Codec, Mp4File};
use lofty::probe::Probe;
use lofty::tag::{Accessor, Tag};

use crate::ReadGate;
use crate::changed_file::{ChangedFile, read_at};
use crate::comment_count::has_too_many_comments;
use crate::gated_file::GatedFile;
use crate::id3v2::{Id3v2Tag, WithoutChapters, id3v2_tags, with_readable_tags};
use crate::song_length::find_length;

/// Tags and audio properties of one file, shaped like the `songs` columns.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Metadata {
    /// The title tag, or the file name without its extension when there is none.
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub duration_sec: Option<f64>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u8>,
    pub bitrate_kbps: Option<u32>,
    pub codec: Option<&'static str>,
}

/// Reads tags and audio properties, through the [`ReadGate`]. Never fails: a missing, unreadable or
/// untagged file gets its file name as the title and `None` for what could not be read. Title,
/// artist and album come from the primary tag first, then from the file's other tags, field by
/// field.
///
/// A file that doesn't say how long the song is is read to its end to find that out. `cancelled` is
/// asked while that goes on, and the duration is left out as soon as it says yes.
pub fn read_metadata(
    path: &Path,
    read_gate: &Arc<ReadGate>,
    cancelled: impl Fn() -> bool,
) -> Metadata {
    let mut file = GatedFile::open(path, read_gate);
    let mut metadata = metadata_of(path, file.as_mut().map_err(|err| err.kind().into()));
    let extension = path.extension().and_then(|extension| extension.to_str());
    if metadata.duration_sec.is_none()
        && let Ok(file) = file
        && let Some(length) = find_length(Box::new(file), extension, cancelled)
    {
        let channels = length
            .channels
            .and_then(|channels| channels.try_into().ok());
        metadata.duration_sec = Some(length.duration.as_secs_f64());
        metadata.sample_rate = metadata.sample_rate.or(Some(length.sample_rate));
        metadata.channels = metadata.channels.or(channels);
        metadata.bitrate_kbps = length.bitrate_kbps.or(metadata.bitrate_kbps);
    }
    metadata
}

/// Like [`read_metadata`], from the file as it was opened and without a read of the whole file. The
/// duration of an MP3 and of a raw AAC file is left out: the tag reader guesses it when the file
/// doesn't say it.
pub(crate) fn metadata_of(path: &Path, file: io::Result<impl Read + Seek>) -> Metadata {
    let file_name = path
        .file_stem()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned();
    let Some((file, codec)) = file.ok().and_then(|file| read_file(path, file)) else {
        return Metadata {
            title: file_name,
            ..Metadata::default()
        };
    };
    let tags: Vec<&Tag> = file.primary_tag().into_iter().chain(file.tags()).collect();
    let properties = file.properties();
    let duration = Some(properties.duration())
        .filter(|duration| !duration.is_zero() && file.file_type() != FileType::Mpeg);
    Metadata {
        title: tag_text(&tags, Tag::title).unwrap_or(file_name),
        artist: tag_text(&tags, Tag::artist),
        album: tag_text(&tags, Tag::album),
        duration_sec: duration.map(|duration| duration.as_secs_f64()),
        sample_rate: properties.sample_rate().filter(|rate| *rate > 0),
        channels: properties.channels().filter(|channels| *channels > 0),
        bitrate_kbps: properties
            .audio_bitrate()
            .filter(|bitrate| *bitrate > 0)
            .or(properties.overall_bitrate())
            .filter(|bitrate| *bitrate > 0),
        codec,
    }
}

/// Finds out what kind of file it is, by its bytes and else by its name, to read its tags with
/// `options`. Compressed ID3v2 frames and chapters are left out. This fails, or the read of the tags
/// does, when they have more entries than a normal file.
pub(crate) fn probe<File: Read + Seek>(
    path: &Path,
    mut file: File,
    options: ParseOptions,
) -> io::Result<Probe<BufReader<WithoutChapters<ChangedFile<File>>>>> {
    let tags = id3v2_tags(&mut file).unwrap_or_default();
    if has_too_many_comments(&mut file, tags.last().map_or(0, Id3v2Tag::end)) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let has_chunks = read_at(&mut file, 0).is_ok_and(|start| [*b"RIFF", *b"FORM"].contains(&start));
    let file = with_readable_tags(file, &tags)?;
    let file = BufReader::new(WithoutChapters::new(file, has_chunks));
    let probe = match FileType::from_path(path) {
        Some(file_type) => Probe::with_file_type(file, file_type),
        None => Probe::new(file),
    };
    probe.options(options).guess_file_type()
}

fn read_file(path: &Path, file: impl Read + Seek) -> Option<(TaggedFile, Option<&'static str>)> {
    let mut options = ParseOptions::new()
        .parsing_mode(ParsingMode::Relaxed)
        .read_cover_art(false);
    let mut probe = probe(path, file, options).ok()?;
    let codec = match probe.file_type() {
        Some(FileType::Mp4) => {
            let mp4 = Mp4File::read_from(&mut probe.into_inner(), options).ok()?;
            let codec = match mp4.properties().codec() {
                Some(Mp4Codec::AAC) => Some("AAC"),
                Some(Mp4Codec::ALAC) => Some("ALAC"),
                Some(Mp4Codec::MP3) => Some("MP3"),
                Some(Mp4Codec::FLAC) => Some("FLAC"),
                _ => None,
            };
            return Some((mp4.into(), codec));
        }
        Some(FileType::Aac) => {
            // The tag reader would go through all of the file for them.
            probe = probe.options(options.read_properties(false));
            Some("AAC")
        }
        Some(FileType::Aiff | FileType::Wav) => Some("PCM"),
        Some(FileType::Ape) => Some("APE"),
        Some(FileType::Dff | FileType::Dsf) => Some("DSD"),
        Some(FileType::Flac) => Some("FLAC"),
        Some(FileType::Mpeg) => Some("MP3"),
        Some(FileType::Mpc) => Some("Musepack"),
        Some(FileType::Opus) => Some("Opus"),
        Some(FileType::Vorbis) => Some("Vorbis"),
        Some(FileType::Speex) => Some("Speex"),
        Some(FileType::WavPack) => Some("WavPack"),
        _ => None,
    };
    Some((probe.read().ok()?, codec))
}

fn tag_text<'a>(
    tags: &[&'a Tag],
    field: impl Fn(&'a Tag) -> Option<std::borrow::Cow<'a, str>>,
) -> Option<String> {
    tags.iter().find_map(|tag| {
        let text = field(tag)?;
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    })
}
