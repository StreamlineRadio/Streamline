//! The cover of a song: the picture in the tags of its file, as the thumbnails that the cache
//! holds.

use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::sync::Arc;

use lofty::config::{ParseOptions, ParsingMode};
use lofty::file::{TaggedFile, TaggedFileExt};
use lofty::picture::{Picture, PictureType};
use lofty::tag::Tag;
use streamline_core::media_protocol::{ART_SIZES, ArtFormat, art_path, is_song_id};
use symphonia::core::io::MediaSource;

use crate::ReadGate;
use crate::cache_file::write_file;
use crate::gated_file::GatedFile;
use crate::metadata::probe;
use crate::source::ReadError;
use crate::thumbnails::{Thumbnails, make_thumbnails};

/// What the tags of a file may hold, all their pictures together. They are in memory at once.
const MAX_TAG_BYTES: u64 = 32 * 1024 * 1024;

/// The media type of a picture that is only a link to one, in ID3v2 and FLAC.
const LINK: &str = "-->";

/// Why a song gets no cover, though its file seems to have one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoverArtError {
    /// The file can't be read.
    Io(io::ErrorKind),
    /// The tags can't be read.
    BrokenTags,
    /// The picture is no JPEG or PNG, or of a kind that the decoder doesn't have.
    Unsupported,
    /// The tags hold too many bytes, or the picture has too many pixels.
    TooLarge,
    /// The picture is damaged or cut off.
    Broken,
}

/// The picture in the tags of a song that becomes its cover, as it is in the file.
pub struct CoverPicture(Picture);

/// A cover as a thumbnail for each of [`ART_SIZES`].
#[derive(Debug, Clone, PartialEq)]
pub struct CoverArt {
    thumbnails: Thumbnails,
}

/// Finds the cover in the tags of the file at `path`: its front cover, or else the first picture.
/// `None` when it has no picture. This reads the tags only, through the [`ReadGate`].
pub fn read_cover_picture(
    path: &Path,
    read_gate: &Arc<ReadGate>,
) -> Result<Option<CoverPicture>, CoverArtError> {
    let file = GatedFile::open(path, read_gate).map_err(|err| CoverArtError::Io(err.kind()))?;
    Ok(find_picture(Box::new(file), path)?.map(CoverPicture))
}

/// A panic, such as a bug that a damaged picture meets, is an error too.
fn or_broken<T>(work: impl FnOnce() -> Result<T, CoverArtError>) -> Result<T, CoverArtError> {
    panic::catch_unwind(AssertUnwindSafe(work)).unwrap_or(Err(CoverArtError::Broken))
}

impl CoverPicture {
    /// Scales the picture down. This takes up to 300 MB of memory, see `thumbnails`.
    pub fn to_cover_art(&self) -> Result<CoverArt, CoverArtError> {
        or_broken(|| {
            let thumbnails = make_thumbnails(self.0.data())?;
            Ok(CoverArt { thumbnails })
        })
    }
}

fn find_picture(
    media: Box<dyn MediaSource>,
    path: &Path,
) -> Result<Option<Picture>, CoverArtError> {
    let options = ParseOptions::new()
        .parsing_mode(ParsingMode::Relaxed)
        .read_properties(false);
    let read_error = ReadError::default();
    let media = read_error.watch(Box::new(TagReads {
        media,
        left: MAX_TAG_BYTES,
    }));
    or_broken(|| {
        let file = probe(path, media, options)
            .map_err(Into::into)
            .and_then(|probe| probe.read());
        // The tag reader can carry on without what it couldn't read.
        match (read_error.first(), file) {
            (Some(io::ErrorKind::FileTooLarge), _) => Err(CoverArtError::TooLarge),
            (Some(kind), _) => Err(CoverArtError::Io(kind)),
            (None, Err(_)) => Err(CoverArtError::BrokenTags),
            (None, Ok(file)) => Ok(choose(&file)),
        }
    })
}

fn choose(file: &TaggedFile) -> Option<Picture> {
    let is_link = |picture: &&Picture| {
        picture
            .mime_type()
            .is_some_and(|mime_type| mime_type.as_str() == LINK)
    };
    let pictures = || {
        let tags = file.primary_tag().into_iter().chain(file.tags());
        tags.flat_map(Tag::pictures)
            .filter(|picture| !is_link(picture))
    };
    pictures()
        .find(|picture| picture.pic_type() == PictureType::CoverFront)
        .or_else(|| pictures().next())
        .cloned()
}

impl CoverArt {
    /// Writes the thumbnails to the cache, under the song's id, in place of those of an earlier
    /// analysis. A song id that isn't one (such as `../x`) is refused, so nothing is written outside
    /// the cache.
    pub fn store(&self, cache_dir: &Path, song_id: &str) -> io::Result<()> {
        if !is_song_id(song_id) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let Thumbnails { format, files } = &self.thumbnails;
        // The other format goes first, so a song never has both, also when this stops halfway.
        for other in ArtFormat::ALL.into_iter().filter(|other| other != format) {
            for size in ART_SIZES {
                match fs::remove_file(art_path(cache_dir, song_id, size, other)) {
                    Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
                    _ => {}
                }
            }
        }
        for (file, size) in files.iter().zip(ART_SIZES) {
            write_file(&art_path(cache_dir, song_id, size, *format), file)?;
        }
        Ok(())
    }
}

/// A file that fails with `FileTooLarge` once `left` bytes of it are read.
struct TagReads {
    media: Box<dyn MediaSource>,
    left: u64,
}

impl Read for TagReads {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let length = buffer
            .len()
            .min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let read = self.media.read(&mut buffer[..length])?;
        self.left -= read as u64;
        Ok(read)
    }
}

impl Seek for TagReads {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.media.seek(to)
    }
}

impl MediaSource for TagReads {
    fn is_seekable(&self) -> bool {
        self.media.is_seekable()
    }

    fn byte_len(&self) -> Option<u64> {
        self.media.byte_len()
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::path::PathBuf;

    use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
    use lofty::picture::{MimeType, PictureType};

    use super::*;
    use crate::broken_file::BrokenFile;
    use crate::test_files::{picture, song_with_pictures};

    const RED: [u8; 3] = [255, 0, 0];
    const BLUE: [u8; 3] = [0, 0, 255];

    const SONG_ID: &str = "d2cb26a4358f79c069d3542f5dfec22b";

    fn cover(colour: [u8; 3]) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        DynamicImage::from(RgbImage::from_pixel(100, 100, Rgb(colour)))
            .write_to(&mut bytes, ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    fn cover_art(name: &str, song: Vec<u8>) -> Result<Option<CoverArt>, CoverArtError> {
        find_picture(Box::new(Cursor::new(song)), Path::new(name))?
            .map(|picture| CoverPicture(picture).to_cover_art())
            .transpose()
    }

    /// The colour in the middle of a thumbnail, rounded to 0 or 255 for each channel.
    fn colour(thumbnail: &[u8]) -> [u8; 3] {
        let thumbnail = image::load_from_memory(thumbnail).unwrap().into_rgb8();
        thumbnail
            .get_pixel(thumbnail.width() / 2, thumbnail.height() / 2)
            .0
            .map(|channel| if channel < 128 { 0 } else { 255 })
    }

    #[track_caller]
    fn assert_cover(found: Result<Option<CoverArt>, CoverArtError>, expected: [u8; 3]) {
        let cover_art = found.unwrap().expect("a cover");
        assert_eq!(
            cover_art
                .thumbnails
                .files
                .map(|thumbnail| colour(&thumbnail)),
            [expected; 2]
        );
    }

    #[test]
    fn the_picture_is_found_in_the_tags_of_every_format() {
        for name in [
            "mp3-cbr.mp3",
            "aac-faststart.m4a",
            "aac-moov-end.m4a",
            "flac.flac",
            "vorbis.ogg",
            "opus.opus",
            "wav.wav",
        ] {
            let front = picture(PictureType::CoverFront, MimeType::Png, cover(RED));
            assert_cover(cover_art(name, song_with_pictures(name, vec![front])), RED);
        }
    }

    /// The bytes after the picture are `CHAPCTOC` 100 times in base64, which is how an Ogg file has
    /// its pictures. It takes them at each of the 3 places where such a text can start.
    #[test]
    fn a_cover_may_have_the_names_of_chapters_in_its_text() {
        let names = [0x08, 0x70, 0x0F, 0x09, 0x33, 0x82].repeat(100);
        let bytes = [
            cover(RED),
            names.clone(),
            vec![0],
            names.clone(),
            vec![0],
            names,
        ]
        .concat();
        for name in ["vorbis.ogg", "opus.opus"] {
            let front = picture(PictureType::CoverFront, MimeType::Png, bytes.clone());
            let song = song_with_pictures(name, vec![front]);
            assert!(song.windows(8).any(|text| text == b"CHAPCTOC"), "{name}");

            assert_cover(cover_art(name, song), RED);
        }
    }

    #[test]
    fn a_song_without_a_picture_has_no_cover() {
        for name in ["mp3-cbr.mp3", "aac-faststart.m4a", "flac.flac", "wav.wav"] {
            let song = song_with_pictures(name, Vec::new());
            assert_eq!(cover_art(name, song), Ok(None), "{name}");
        }
    }

    #[test]
    fn the_front_cover_goes_before_other_pictures_and_else_the_first_one() {
        for name in ["mp3-cbr.mp3", "flac.flac", "vorbis.ogg"] {
            let back = || picture(PictureType::CoverBack, MimeType::Png, cover(BLUE));
            let front = picture(PictureType::CoverFront, MimeType::Png, cover(RED));
            let artist = picture(PictureType::Artist, MimeType::Png, cover(RED));

            assert_cover(
                cover_art(name, song_with_pictures(name, vec![back(), front])),
                RED,
            );
            assert_cover(
                cover_art(name, song_with_pictures(name, vec![back(), artist])),
                BLUE,
            );
        }
    }

    #[test]
    fn a_picture_that_is_only_a_link_is_passed_over() {
        let link = || {
            picture(
                PictureType::CoverFront,
                MimeType::Unknown("-->".to_owned()),
                b"https://example.com/cover.jpg".to_vec(),
            )
        };
        let back = picture(PictureType::CoverBack, MimeType::Png, cover(BLUE));

        let song = song_with_pictures("mp3-cbr.mp3", vec![link()]);
        assert_eq!(cover_art("mp3-cbr.mp3", song), Ok(None));
        let song = song_with_pictures("mp3-cbr.mp3", vec![link(), back]);
        assert_cover(cover_art("mp3-cbr.mp3", song), BLUE);
    }

    #[test]
    fn the_type_that_the_tags_give_a_picture_does_not_matter() {
        for mime_type in [
            MimeType::Jpeg,
            MimeType::Gif,
            MimeType::Unknown("text/html".to_owned()),
        ] {
            let front = picture(PictureType::CoverFront, mime_type, cover(RED));
            assert_cover(
                cover_art(
                    "mp3-cbr.mp3",
                    song_with_pictures("mp3-cbr.mp3", vec![front]),
                ),
                RED,
            );
        }
    }

    #[test]
    fn what_is_no_picture_or_a_broken_one_gives_the_reason() {
        let mut cut_off = cover(RED);
        cut_off.truncate(60);
        for (data, reason) in [
            (b"not a picture".to_vec(), CoverArtError::Unsupported),
            (cut_off, CoverArtError::Broken),
        ] {
            let front = picture(PictureType::CoverFront, MimeType::Png, data);
            let song = song_with_pictures("flac.flac", vec![front]);
            assert_eq!(cover_art("flac.flac", song), Err(reason));
        }
    }

    #[test]
    fn tags_that_hold_too_much_are_not_read() {
        // A FLAC file holds at most 16 MB per picture.
        let pictures = [RED, BLUE, RED].map(|colour| {
            let mut data = cover(colour);
            data.resize(12 * 1024 * 1024, 0);
            picture(PictureType::CoverBack, MimeType::Png, data)
        });

        let song = song_with_pictures("flac.flac", pictures.into());

        assert_eq!(cover_art("flac.flac", song), Err(CoverArtError::TooLarge));
    }

    #[test]
    fn a_picture_of_20_mb_is_a_cover_unless_the_tag_reader_refuses_it() {
        let mut data = cover(RED);
        data.resize(20 * 1024 * 1024, 0);
        let cover_art = |name| {
            let front = picture(PictureType::CoverFront, MimeType::Png, data.clone());
            cover_art(name, song_with_pictures(name, vec![front]))
        };

        assert!(cover_art("mp3-cbr.mp3").unwrap().is_some());
        // The tag reader takes the tags of an MP4 file in one piece, of at most 16 MB.
        assert_eq!(
            cover_art("aac-faststart.m4a"),
            Err(CoverArtError::BrokenTags)
        );
    }

    #[test]
    fn a_file_that_fails_to_read_or_a_decoder_that_panics_gives_the_reason() {
        let front = || picture(PictureType::CoverFront, MimeType::Png, cover(RED));
        for name in ["mp3-cbr.mp3", "flac.flac", "aac-faststart.m4a"] {
            for (panics, reason) in [
                (false, CoverArtError::Io(io::ErrorKind::ConnectionReset)),
                (true, CoverArtError::Broken),
            ] {
                let song = Cursor::new(song_with_pictures(name, vec![front()]));
                let media = BrokenFile::new(song, 50, panics);
                let found = find_picture(Box::new(media), Path::new(name));
                assert_eq!(found, Err(reason), "{name}");
            }
        }
        let missing = PathBuf::from("/nowhere/song.mp3");
        assert_eq!(
            read_cover_picture(&missing, &Arc::new(ReadGate::new())).err(),
            Some(CoverArtError::Io(io::ErrorKind::NotFound))
        );
    }

    #[test]
    fn a_stored_cover_is_what_the_protocol_serves() {
        let cache = tempfile::tempdir().unwrap();
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio/mp3-cbr-art.mp3");
        let picture = read_cover_picture(&path, &Arc::new(ReadGate::new())).unwrap();
        let cover_art = picture.unwrap().to_cover_art().unwrap();

        cover_art.store(cache.path(), SONG_ID).unwrap();

        // The cover of the fixture is 104 x 104.
        for (size, longest_side) in [(64, 64), (256, 104)] {
            let thumbnail =
                fs::read(art_path(cache.path(), SONG_ID, size, ArtFormat::Jpeg)).unwrap();
            let thumbnail =
                image::load_from_memory_with_format(&thumbnail, ImageFormat::Jpeg).unwrap();
            assert_eq!(thumbnail.width().max(thumbnail.height()), longest_side);
        }
    }

    fn see_through_cover() -> Vec<u8> {
        fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/pictures/palette.png"))
            .unwrap()
    }

    fn cover_art_of(picture: Vec<u8>) -> CoverArt {
        let thumbnails = make_thumbnails(&picture).unwrap();
        CoverArt { thumbnails }
    }

    /// The formats that the cache has of the cover, for each size.
    fn stored_formats(cache_dir: &Path) -> [Vec<ArtFormat>; 2] {
        ART_SIZES.map(|size| {
            let is_stored = |format| art_path(cache_dir, SONG_ID, size, format).is_file();
            let formats = ArtFormat::ALL.into_iter();
            formats.filter(|format| is_stored(*format)).collect()
        })
    }

    #[test]
    fn a_cover_is_served_as_it_was_stored_also_after_one_of_the_other_format() {
        let cache = tempfile::tempdir().unwrap();
        for (picture, format, content_type) in [
            (cover(RED), ArtFormat::Jpeg, "image/jpeg"),
            (see_through_cover(), ArtFormat::Png, "image/png"),
            (cover(BLUE), ArtFormat::Jpeg, "image/jpeg"),
        ] {
            let cover_art = cover_art_of(picture);

            cover_art.store(cache.path(), SONG_ID).unwrap();

            assert_eq!(stored_formats(cache.path()), [vec![format], vec![format]]);
            for (size, file) in ART_SIZES.into_iter().zip(cover_art.thumbnails.files) {
                let uri = format!("streamline-media://localhost/art/{SONG_ID}?size={size}");
                let request = http::Request::get(uri).body(Vec::new()).unwrap();
                let response =
                    streamline_core::media_protocol::respond(cache.path(), &[], &request);
                assert_eq!(response.status(), 200);
                assert_eq!(response.headers()["content-type"], content_type);
                assert_eq!(*response.body(), file);
            }
        }
    }

    #[test]
    fn a_cover_that_is_stored_halfway_has_one_format_and_can_be_stored_again() {
        let cache = tempfile::tempdir().unwrap();
        cover_art_of(cover(RED))
            .store(cache.path(), SONG_ID)
            .unwrap();
        let see_through = cover_art_of(see_through_cover());
        let in_the_way = art_path(cache.path(), SONG_ID, 256, ArtFormat::Png);
        fs::create_dir_all(in_the_way.join("a folder")).unwrap();

        assert!(see_through.store(cache.path(), SONG_ID).is_err());
        assert_eq!(
            stored_formats(cache.path()),
            [vec![ArtFormat::Png], Vec::new()]
        );

        fs::remove_dir_all(&in_the_way).unwrap();
        see_through.store(cache.path(), SONG_ID).unwrap();
        assert_eq!(
            stored_formats(cache.path()),
            [vec![ArtFormat::Png], vec![ArtFormat::Png]]
        );
    }

    #[test]
    fn a_cover_is_not_stored_outside_the_cache() {
        let directory = tempfile::tempdir().unwrap();
        let cache = directory.path().join("cache");
        let front = picture(PictureType::CoverFront, MimeType::Png, cover(RED));
        let song = song_with_pictures("mp3-cbr.mp3", vec![front]);
        let cover_art = cover_art("mp3-cbr.mp3", song).unwrap().unwrap();

        for song_id in ["../../escaped", "", "D2CB26A4358F79C069D3542F5DFEC22B"] {
            assert!(cover_art.store(&cache, song_id).is_err(), "{song_id}");
        }

        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_cover_that_cannot_be_written_leaves_nothing_behind() {
        let cache = tempfile::tempdir().unwrap();
        let taken = art_path(cache.path(), SONG_ID, 64, ArtFormat::Jpeg);
        fs::create_dir_all(taken.join("in the way")).unwrap();
        let front = picture(PictureType::CoverFront, MimeType::Png, cover(RED));
        let song = song_with_pictures("mp3-cbr.mp3", vec![front]);
        let cover_art = cover_art("mp3-cbr.mp3", song).unwrap().unwrap();

        assert!(cover_art.store(cache.path(), SONG_ID).is_err());

        let left: Vec<_> = fs::read_dir(taken.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(left, [taken]);
    }
}
