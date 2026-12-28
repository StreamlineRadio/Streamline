//! Makes the thumbnails of a cover from the picture in a song's tags. Such a picture comes from
//! anywhere, so it can be broken, not a picture at all, or made to fill the memory.

use std::io::Cursor;

use image::codecs::jpeg::{JpegDecoder, JpegEncoder};
use image::codecs::png::PngDecoder;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageError, ImageFormat, Limits, Rgba};
use streamline_core::media_protocol::ART_SIZES;

use crate::CoverArtError;

/// 5,000 x 5,000. The biggest covers that shops sell are smaller.
const MAX_PIXELS: u64 = 25_000_000;

/// What the pixels may take in memory before they are scaled down: 4 bytes for each of
/// [`MAX_PIXELS`]. A PNG with 16 bits per channel takes 8 bytes for each. What the decoder needs
/// next to this grows with the number of pixels, so [`MAX_PIXELS`] limits that.
const MAX_DECODED_BYTES: u64 = 4 * MAX_PIXELS;

const JPEG_QUALITY: u8 = 80;

const LARGEST_SIZE: u32 = ART_SIZES[ART_SIZES.len() - 1];

/// One JPEG for each of [`ART_SIZES`].
pub(crate) type Thumbnails = [Vec<u8>; ART_SIZES.len()];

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
    let mut picture = scale_down(without_transparency(picture), LARGEST_SIZE);
    picture.apply_orientation(orientation);
    let mut thumbnails = Thumbnails::default();
    for (thumbnail, size) in thumbnails.iter_mut().zip(ART_SIZES).rev() {
        picture = scale_down(picture, size);
        JpegEncoder::new_with_quality(thumbnail, JPEG_QUALITY).encode_image(&picture.to_rgb8())?;
    }
    Ok(thumbnails)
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

/// Lays the picture on white, because a JPEG can't be transparent. This comes before the scaling,
/// which would mix the invisible colour of transparent pixels into those next to them.
fn without_transparency(picture: DynamicImage) -> DynamicImage {
    if !picture.color().has_alpha() {
        return picture;
    }
    let mut picture = picture.into_rgba8();
    for Rgba([red, green, blue, alpha]) in picture.pixels_mut() {
        let opacity = u16::from(*alpha);
        for channel in [red, green, blue] {
            let on_white = u16::from(*channel) * opacity + 255 * (255 - opacity);
            *channel = (on_white / 255) as u8;
        }
        *alpha = 255;
    }
    picture.into()
}

fn scale_down(picture: DynamicImage, size: u32) -> DynamicImage {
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
    near.resize_exact(
        scaled(width, size),
        scaled(height, size),
        FilterType::CatmullRom,
    )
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
    use image::codecs::png::PngEncoder;
    use image::{
        DynamicImage, GrayAlphaImage, GrayImage, ImageBuffer, ImageEncoder, ImageFormat, Rgb,
        RgbImage, Rgba, RgbaImage,
    };

    use super::*;

    const RED: [u8; 3] = [255, 0, 0];
    const BLUE: [u8; 3] = [0, 0, 255];
    const WHITE: [u8; 3] = [255, 255, 255];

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
        [0, 1].map(|index| decoded(&thumbnails[index]).dimensions())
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
        for thumbnail in make_thumbnails(picture).unwrap() {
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

    #[test]
    fn what_is_transparent_becomes_white() {
        // The transparent half is black where nobody sees it, which must not darken the edge.
        let picture = RgbaImage::from_fn(600, 600, |x, _| {
            Rgba(if x < 300 {
                [255, 0, 0, 255]
            } else {
                [0, 0, 0, 0]
            })
        });

        let [_, thumbnail] = make_thumbnails(&png(picture)).unwrap();

        let thumbnail = decoded(&thumbnail);
        assert_looks_like(*thumbnail.get_pixel(64, 128), RED);
        assert_looks_like(*thumbnail.get_pixel(192, 128), WHITE);
        for x in 112..144 {
            assert!(thumbnail.get_pixel(x, 128)[0] > 200, "a dark edge at {x}");
        }
    }

    #[test]
    fn half_transparent_is_halfway_to_white() {
        let picture = RgbaImage::from_pixel(300, 300, Rgba([255, 0, 0, 128]));

        let [small, _] = make_thumbnails(&png(picture)).unwrap();

        assert_looks_like(*decoded(&small).get_pixel(32, 32), [255, 127, 127]);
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
            let [small, _] = make_thumbnails(&picture).unwrap();
            assert_looks_like(*decoded(&small).get_pixel(32, 32), [100, 100, 100]);
        }
    }

    #[test]
    fn an_animation_shows_its_first_frame() {
        let [small, _] = make_thumbnails(&fixture("animated.png")).unwrap();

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
            let [_, thumbnail] = make_thumbnails(&picture).unwrap();
            let thumbnail = decoded(&thumbnail);
            assert_eq!(thumbnail.dimensions(), (128, 256));
            assert_looks_like(*thumbnail.get_pixel(64, 64), RED);
            assert_looks_like(*thumbnail.get_pixel(64, 192), BLUE);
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
