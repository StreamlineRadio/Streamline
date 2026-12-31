//! Makes the thumbnails of a cover from the picture in a song's tags. Such a picture comes from
//! anywhere, so it can be broken, not a picture at all, or made to fill the memory.

use std::io::Cursor;

use image::codecs::jpeg::{JpegDecoder, JpegEncoder};
use image::codecs::png::{PngDecoder, PngEncoder};
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageError, ImageFormat, Limits, Rgba, RgbaImage};
use streamline_core::media_protocol::{ART_SIZES, ArtFormat};

use crate::CoverArtError;

/// 5,000 x 5,000. The biggest covers that shops sell are smaller.
const MAX_PIXELS: u64 = 25_000_000;

/// What the pixels may take in memory before they are scaled down: 4 bytes for each of
/// [`MAX_PIXELS`]. A PNG with 16 bits per channel takes 8 bytes for each. What the decoder needs
/// next to this grows with the number of pixels, so [`MAX_PIXELS`] limits that.
const MAX_DECODED_BYTES: u64 = 4 * MAX_PIXELS;

const JPEG_QUALITY: u8 = 80;

const LARGEST_SIZE: u32 = ART_SIZES[ART_SIZES.len() - 1];

/// The files of the thumbnails, one for each of [`ART_SIZES`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Thumbnails {
    pub format: ArtFormat,
    pub files: [Vec<u8>; ART_SIZES.len()],
}

/// The whole picture in each thumbnail, with its own shape: the longest side gets the size of the
/// thumbnail, or keeps its own when that is shorter.
pub(crate) fn make_thumbnails(picture: &[u8]) -> Result<Thumbnails, CoverArtError> {
    // Other parts of the app turn on more formats of the `image` crate, so its own choice of a
    // decoder would take those too.
    let (picture, orientation) = match image::guess_format(picture) {
        Ok(ImageFormat::Jpeg) if is_cut_off(picture) => return Err(CoverArtError::Broken),
        Ok(ImageFormat::Jpeg) => decode(JpegDecoder::new(Cursor::new(picture))?)?,
        Ok(ImageFormat::Png) => {
            let mut limits = Limits::no_limits();
            limits.max_alloc = Some(MAX_DECODED_BYTES);
            decode(PngDecoder::with_limits(Cursor::new(picture), limits)?)?
        }
        _ => return Err(CoverArtError::Unsupported),
    };
    let (picture, format) = weigh_by_opacity(picture);
    let filter = match format {
        ArtFormat::Jpeg => FilterType::CatmullRom,
        // `CatmullRom` makes an edge sharper by going past the values on both sides of it. Opacity
        // can't go past opaque, so the colours along a see-through part would get lighter.
        ArtFormat::Png => FilterType::Triangle,
    };
    let mut picture = scale_down(picture, LARGEST_SIZE, filter);
    picture.apply_orientation(orientation);
    let mut files = [const { Vec::new() }; ART_SIZES.len()];
    for (file, size) in files.iter_mut().zip(ART_SIZES).rev() {
        picture = scale_down(picture, size, filter);
        match format {
            ArtFormat::Jpeg => JpegEncoder::new_with_quality(file, JPEG_QUALITY)
                .encode_image(&picture.to_rgb8())?,
            ArtFormat::Png => {
                without_weight(picture.to_rgba8()).write_with_encoder(PngEncoder::new(file))?;
            }
        }
    }
    Ok(Thumbnails { format, files })
}

/// Whether the JPEG ends in the middle of its pixels. The decoder would make the rest grey.
fn is_cut_off(jpeg: &[u8]) -> bool {
    const START_OF_SCAN: u8 = 0xDA;
    const END_OF_IMAGE: u8 = 0xD9;
    let last_marker = jpeg.windows(2).rev().find_map(|bytes| match bytes {
        [0xFF, marker @ (START_OF_SCAN | END_OF_IMAGE)] => Some(*marker),
        _ => None,
    });
    last_marker != Some(END_OF_IMAGE)
}

fn decode(mut decoder: impl ImageDecoder) -> Result<(DynamicImage, Orientation), CoverArtError> {
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > MAX_PIXELS
        || decoder.total_bytes() > MAX_DECODED_BYTES
    {
        return Err(CoverArtError::TooLarge);
    }
    let orientation = decoder.orientation()?;
    Ok((DynamicImage::from_decoder(decoder)?, orientation))
}

/// Gets a picture that is see-through somewhere ready to be scaled as a PNG: each colour is weighed
/// by its opacity, so that the invisible colour of see-through pixels doesn't end up in those next to
/// them. This looks at 8 bits per channel, as a thumbnail has no more.
fn weigh_by_opacity(picture: DynamicImage) -> (DynamicImage, ArtFormat) {
    if !picture.color().has_alpha() {
        return (picture, ArtFormat::Jpeg);
    }
    let mut picture = picture.into_rgba8();
    if picture.pixels().all(|pixel| pixel[3] == u8::MAX) {
        return (picture.into(), ArtFormat::Jpeg);
    }
    for Rgba([red, green, blue, alpha]) in picture.pixels_mut() {
        let opacity = u16::from(*alpha);
        for channel in [red, green, blue] {
            *channel = ((u16::from(*channel) * opacity + 127) / 255) as u8;
        }
    }
    (picture.into(), ArtFormat::Png)
}

/// Undoes [`weigh_by_opacity`].
fn without_weight(mut picture: RgbaImage) -> RgbaImage {
    for Rgba([red, green, blue, alpha]) in picture.pixels_mut() {
        let opacity = u16::from(*alpha);
        for channel in [red, green, blue] {
            let weighed = u16::from(*channel) * 255 + opacity / 2;
            *channel = weighed.checked_div(opacity).unwrap_or(0) as u8;
        }
    }
    picture
}

fn scale_down(picture: DynamicImage, size: u32, filter: FilterType) -> DynamicImage {
    let (width, height) = (picture.width(), picture.height());
    let longest = width.max(height);
    if longest <= size {
        return picture;
    }
    let scaled = |length: u32, size: u32| {
        let rounded =
            (u64::from(length) * u64::from(size) + u64::from(longest) / 2) / u64::from(longest);
        (rounded as u32).max(1)
    };
    // The first step is fast and only looks good when it makes a picture much smaller, so it stops
    // at twice the size.
    let twice = 2 * size;
    let near = if longest > twice {
        picture.thumbnail_exact(scaled(width, twice), scaled(height, twice))
    } else {
        picture
    };
    near.resize_exact(scaled(width, size), scaled(height, size), filter)
}

impl From<ImageError> for CoverArtError {
    fn from(err: ImageError) -> Self {
        match err {
            ImageError::Unsupported(_) => CoverArtError::Unsupported,
            ImageError::Limits(_) => CoverArtError::TooLarge,
            _ => CoverArtError::Broken,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Cursor;
    use std::path::Path;

    use image::codecs::jpeg::JpegEncoder;
    use image::{
        DynamicImage, GrayAlphaImage, GrayImage, ImageBuffer, ImageEncoder, ImageFormat, Rgb,
        RgbImage,
    };

    use super::*;

    const RED: [u8; 3] = [255, 0, 0];
    const BLUE: [u8; 3] = [0, 0, 255];

    fn png(picture: impl Into<DynamicImage>) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        picture
            .into()
            .write_to(&mut bytes, ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    fn jpeg(picture: impl Into<DynamicImage>) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        picture
            .into()
            .write_to(&mut bytes, ImageFormat::Jpeg)
            .unwrap();
        bytes.into_inner()
    }

    /// Red on the left and blue on the right.
    fn halves(width: u32, height: u32) -> RgbImage {
        RgbImage::from_fn(width, height, |x, _| {
            Rgb(if x < width / 2 { RED } else { BLUE })
        })
    }

    fn fixture(name: &str) -> Vec<u8> {
        fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../fixtures/pictures")
                .join(name),
        )
        .unwrap()
    }

    fn decoded(thumbnail: &[u8]) -> RgbImage {
        image::load_from_memory_with_format(thumbnail, ImageFormat::Jpeg)
            .unwrap()
            .into_rgb8()
    }

    fn sizes(thumbnails: &Thumbnails) -> [(u32, u32); 2] {
        [0, 1].map(|index| decoded(&thumbnails.files[index]).dimensions())
    }

    #[track_caller]
    fn assert_looks_like(actual: Rgb<u8>, expected: [u8; 3]) {
        let close = actual
            .0
            .iter()
            .zip(expected)
            .all(|(actual, expected)| actual.abs_diff(expected) <= 24);
        assert!(close, "{actual:?} instead of {expected:?}");
    }

    #[track_caller]
    fn assert_is_halves(picture: &[u8]) {
        for thumbnail in make_thumbnails(picture).unwrap().files {
            let thumbnail = decoded(&thumbnail);
            let (width, height) = thumbnail.dimensions();
            assert_looks_like(*thumbnail.get_pixel(width / 4, height / 2), RED);
            assert_looks_like(*thumbnail.get_pixel(width * 3 / 4, height / 2), BLUE);
        }
    }

    #[test]
    fn a_picture_becomes_a_jpeg_of_64_and_one_of_256_pixels() {
        for picture in [png(halves(600, 600)), jpeg(halves(600, 600))] {
            assert_eq!(
                sizes(&make_thumbnails(&picture).unwrap()),
                [(64, 64), (256, 256)]
            );
            assert_is_halves(&picture);
        }
    }

    #[test]
    fn a_picture_that_is_not_square_keeps_its_shape() {
        for ((width, height), expected) in [
            ((600, 300), [(64, 32), (256, 128)]),
            ((300, 600), [(32, 64), (128, 256)]),
            ((300, 257), [(64, 55), (256, 219)]),
            ((3_000, 2), [(64, 1), (256, 1)]),
        ] {
            let thumbnails = make_thumbnails(&png(halves(width, height))).unwrap();

            assert_eq!(sizes(&thumbnails), expected, "{width} x {height}");
        }
    }

    #[test]
    fn a_small_picture_is_not_enlarged() {
        let thumbnails = make_thumbnails(&png(halves(100, 50))).unwrap();
        assert_eq!(sizes(&thumbnails), [(64, 32), (100, 50)]);

        let thumbnails = make_thumbnails(&png(halves(1, 1))).unwrap();
        assert_eq!(sizes(&thumbnails), [(1, 1), (1, 1)]);
    }

    /// Both thumbnails of a cover that is see-through somewhere.
    #[track_caller]
    fn see_through(picture: &[u8]) -> [RgbaImage; 2] {
        let thumbnails = make_thumbnails(picture).unwrap();
        assert_eq!(thumbnails.format, ArtFormat::Png);
        thumbnails.files.map(|thumbnail| {
            image::load_from_memory_with_format(&thumbnail, ImageFormat::Png)
                .unwrap()
                .into_rgba8()
        })
    }

    /// `opaque` on the left and `hidden`, which nobody sees, on the right.
    fn half_see_through(opaque: [u8; 3], hidden: [u8; 3]) -> RgbaImage {
        RgbaImage::from_fn(600, 600, |x, _| {
            let ([red, green, blue], alpha) = if x < 300 { (opaque, 255) } else { (hidden, 0) };
            Rgba([red, green, blue, alpha])
        })
    }

    #[test]
    fn a_see_through_png_stays_see_through() {
        let picture = DynamicImage::from(half_see_through(RED, BLUE));
        for (name, picture, expected) in [
            ("RGBA", png(picture.clone()), RED),
            ("16 bits", png(picture.to_rgba16()), RED),
            ("grey", png(picture.to_luma_alpha8()), [54; 3]),
            ("16 bits of grey", png(picture.to_luma_alpha16()), [54; 3]),
            ("a colour table", fixture("palette.png"), RED),
        ] {
            for thumbnail in see_through(&picture) {
                let (width, height) = thumbnail.dimensions();
                let Rgba([red, green, blue, alpha]) = *thumbnail.get_pixel(width / 4, height / 2);
                assert_eq!(([red, green, blue], alpha), (expected, 255), "{name}");
                let right = thumbnail.get_pixel(width * 3 / 4, height / 2);
                assert_eq!(right[3], 0, "{name}");
            }
        }
    }

    #[test]
    fn nothing_shows_around_what_is_see_through() {
        const COLOUR: [u8; 3] = [200, 128, 40];
        for hidden in [[0; 3], [255; 3], [0, 255, 0]] {
            // A disc, so its edge falls on the pixels of the thumbnail in every way.
            let disc = RgbaImage::from_fn(1_000, 1_000, |x, y| {
                let ([red, green, blue], alpha) = if x.pow(2) + y.pow(2) < 700_u32.pow(2) {
                    (COLOUR, 255)
                } else {
                    (hidden, 0)
                };
                Rgba([red, green, blue, alpha])
            });

            for thumbnail in see_through(&png(disc)) {
                for (x, y, pixel) in thumbnail.enumerate_pixels() {
                    // How much of each colour is seen.
                    let seen = |colour: u8| i32::from(colour) * i32::from(pixel[3]) / 255;
                    for (channel, expected) in COLOUR.into_iter().enumerate() {
                        let difference = seen(pixel[channel]) - seen(expected);
                        assert!(difference.abs() <= 2, "{pixel:?} at {x}, {y}");
                    }
                }
            }
        }
    }

    #[test]
    fn what_is_half_see_through_stays_so() {
        let pixel = Rgba([255, 0, 100, 128]);

        for size in [300, 10] {
            let picture = RgbaImage::from_pixel(size, size, pixel);
            for thumbnail in see_through(&png(picture)) {
                assert!(thumbnail.pixels().all(|found| *found == pixel));
            }
        }
    }

    #[test]
    fn a_cover_that_is_wholly_see_through_stays_so() {
        let picture = RgbaImage::from_pixel(300, 300, Rgba([255, 0, 0, 0]));

        for thumbnail in see_through(&png(picture)) {
            assert!(thumbnail.pixels().all(|pixel| pixel[3] == 0));
        }
    }

    #[test]
    fn one_see_through_pixel_makes_a_png() {
        for alpha in [0, 254] {
            let mut picture = RgbaImage::from_pixel(600, 600, Rgba([255, 0, 0, 255]));
            picture.put_pixel(599, 599, Rgba([255, 0, 0, alpha]));

            let thumbnails = see_through(&png(picture));

            assert_eq!(thumbnails[1].dimensions(), (256, 256));
        }
    }

    #[test]
    fn a_cover_without_see_through_pixels_becomes_a_jpeg() {
        let picture = DynamicImage::from(halves(300, 300));
        for picture in [
            jpeg(picture.clone()),
            png(picture.clone()),
            png(picture.to_rgba8()),
            png(picture.to_rgba16()),
            png(picture.to_luma_alpha8()),
        ] {
            let thumbnails = make_thumbnails(&picture).unwrap();

            assert_eq!(thumbnails.format, ArtFormat::Jpeg);
            assert_eq!(sizes(&thumbnails), [(64, 64), (256, 256)]);
        }
    }

    #[test]
    fn every_kind_of_jpeg_and_png_works() {
        let deep = ImageBuffer::from_fn(300, 300, |x, _| {
            Rgb(if x < 150 {
                [u16::MAX, 0, 0]
            } else {
                [0, 0, u16::MAX]
            })
        });
        assert_is_halves(&png(DynamicImage::ImageRgb16(deep)));
        assert_is_halves(&fixture("progressive.jpg"));
        assert_is_halves(&fixture("cmyk.jpg"));
        assert_is_halves(&fixture("interlaced.png"));

        let gray = GrayImage::from_pixel(300, 300, [100].into());
        let gray_alpha = GrayAlphaImage::from_pixel(300, 300, [100, 255].into());
        for picture in [png(gray.clone()), jpeg(gray), png(gray_alpha)] {
            let [small, _] = make_thumbnails(&picture).unwrap().files;
            assert_looks_like(*decoded(&small).get_pixel(32, 32), [100, 100, 100]);
        }
    }

    #[test]
    fn an_animation_shows_its_first_frame() {
        let [small, _] = make_thumbnails(&fixture("animated.png")).unwrap().files;

        assert_looks_like(*decoded(&small).get_pixel(16, 16), RED);
    }

    /// An EXIF block that says nothing but how the picture is turned.
    fn exif(orientation: u8) -> Vec<u8> {
        let mut exif = b"II*\0\x08\0\0\0\x01\0".to_vec();
        exif.extend([0x12, 0x01, 3, 0, 1, 0, 0, 0, orientation, 0, 0, 0]);
        exif.extend([0; 4]);
        exif
    }

    #[test]
    fn a_picture_is_turned_the_way_its_exif_says() {
        let picture = halves(400, 200);
        let mut turned_jpeg = Vec::new();
        let mut encoder = JpegEncoder::new(&mut turned_jpeg);
        encoder.set_exif_metadata(exif(6)).unwrap();
        encoder.encode_image(&picture).unwrap();
        let mut turned_png = Vec::new();
        let mut encoder = PngEncoder::new(&mut turned_png);
        encoder.set_exif_metadata(exif(6)).unwrap();
        encoder
            .write_image(&picture, 400, 200, image::ExtendedColorType::Rgb8)
            .unwrap();

        for picture in [turned_jpeg, turned_png] {
            // 6 is a quarter turn clockwise, so the left half ends up on top.
            let [_, thumbnail] = make_thumbnails(&picture).unwrap().files;
            let thumbnail = decoded(&thumbnail);
            assert_eq!(thumbnail.dimensions(), (128, 256));
            assert_looks_like(*thumbnail.get_pixel(64, 64), RED);
            assert_looks_like(*thumbnail.get_pixel(64, 192), BLUE);
        }
    }

    #[test]
    fn a_see_through_picture_is_turned_too() {
        let mut turned = Vec::new();
        let mut encoder = PngEncoder::new(&mut turned);
        encoder.set_exif_metadata(exif(6)).unwrap();
        half_see_through(RED, BLUE)
            .write_with_encoder(encoder)
            .unwrap();

        for thumbnail in see_through(&turned) {
            let (width, height) = thumbnail.dimensions();
            assert_eq!(thumbnail.get_pixel(width / 2, height / 4)[3], 255);
            assert_eq!(thumbnail.get_pixel(width / 2, height * 3 / 4)[3], 0);
        }
    }

    #[test]
    fn a_picture_that_is_no_jpeg_or_png_is_refused() {
        for (name, bytes) in [
            ("nothing", b"".as_slice()),
            ("text", b"https://example.com/cover.jpg"),
            ("GIF", b"GIF89a\x01\0\x01\0\0\0\0;"),
            ("BMP", b"BM\x3A\0\0\0\0\0\0\0\x36\0\0\0"),
            ("WebP", b"RIFF\x1A\0\0\0WEBPVP8L\x0D\0\0\0\x2F"),
        ] {
            assert_eq!(
                make_thumbnails(bytes).err(),
                Some(CoverArtError::Unsupported),
                "{name}"
            );
        }
    }

    /// The PNG with another width and height in its header, which has a checksum.
    fn with_dimensions(mut png: Vec<u8>, width: u32, height: u32) -> Vec<u8> {
        png[16..20].copy_from_slice(&width.to_be_bytes());
        png[20..24].copy_from_slice(&height.to_be_bytes());
        let mut checksum = u32::MAX;
        for byte in &png[12..29] {
            checksum ^= u32::from(*byte);
            for _ in 0..8 {
                let carry = checksum & 1;
                checksum = (checksum >> 1) ^ (0xEDB8_8320 * carry);
            }
        }
        png[29..33].copy_from_slice(&(!checksum).to_be_bytes());
        png
    }

    #[test]
    fn a_small_file_that_says_it_is_a_huge_picture_is_refused() {
        let small_png = png(halves(32, 32));
        for (width, height) in [
            (50_000, 50_000),
            (5_000, 5_001),
            (25_000_001, 1),
            (1, 25_000_001),
            (i32::MAX as u32, i32::MAX as u32),
        ] {
            let bomb = with_dimensions(small_png.clone(), width, height);
            assert_eq!(
                make_thumbnails(&bomb).err(),
                Some(CoverArtError::TooLarge),
                "{width} x {height}"
            );
        }

        let mut bomb = jpeg(halves(32, 32));
        let start_of_frame = bomb
            .windows(2)
            .position(|marker| marker == [0xFF, 0xC0])
            .unwrap();
        bomb[start_of_frame + 5..start_of_frame + 9].fill(0xFF);
        assert_eq!(make_thumbnails(&bomb).err(), Some(CoverArtError::TooLarge));
    }

    /// 16 million pixels are few enough, but each takes 8 bytes.
    #[test]
    fn a_picture_that_takes_too_much_memory_for_its_pixels_is_refused() {
        let deep = ImageBuffer::from_pixel(8, 8, Rgba([u16::MAX; 4]));
        let bomb = with_dimensions(png(DynamicImage::ImageRgba16(deep)), 4_000, 4_000);

        assert_eq!(make_thumbnails(&bomb).err(), Some(CoverArtError::TooLarge));
    }

    #[test]
    fn a_picture_that_is_cut_off_is_refused() {
        let photo = RgbImage::from_fn(300, 300, |x, y| {
            Rgb([(x * y) as u8, (x * 7) as u8, (y * 5) as u8])
        });
        for picture in [png(photo.clone()), jpeg(photo), fixture("progressive.jpg")] {
            assert!(make_thumbnails(&picture).is_ok());
            for percent in [2, 10, 50, 90, 99] {
                let cut = &picture[..picture.len() * percent / 100];
                assert_eq!(
                    make_thumbnails(cut).err(),
                    Some(CoverArtError::Broken),
                    "{percent}%"
                );
            }
        }
    }

    #[test]
    fn damaged_pictures_neither_panic_nor_hang() {
        let photo = RgbImage::from_fn(200, 200, |x, y| {
            Rgb([(x * y) as u8, (x * 7) as u8, (y * 5) as u8])
        });
        let mut state = 0x2545_F491_4F6C_DD1D_u64;
        let mut random = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as usize
        };
        for picture in [
            png(photo.clone()),
            jpeg(photo),
            fixture("progressive.jpg"),
            fixture("cmyk.jpg"),
            fixture("animated.png"),
            fixture("palette.png"),
            png(half_see_through(RED, BLUE)),
        ] {
            for trial in 0..60 {
                let mut damaged = picture.clone();
                // Half of the trials hit the headers.
                let reach = if trial % 2 == 0 {
                    picture.len().min(700)
                } else {
                    picture.len()
                };
                for _ in 0..1 + random() % 8 {
                    damaged[random() % reach] = random() as u8;
                }
                let _ = make_thumbnails(&damaged);
            }
        }
    }
}
