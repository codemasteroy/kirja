//! Makes the copy of a receipt that an AI assistant sees. The stored receipt is not changed.

use std::io::Cursor;

use anyhow::{anyhow, bail, Result};
use image::{
    codecs::jpeg::JpegEncoder, imageops::FilterType, DynamicImage, ImageDecoder, ImageFormat,
    ImageReader, Limits, RgbImage,
};

/// Claude refuses larger images when a conversation has many of them, and others shrink them.
pub(crate) const MAX_SIDE: u32 = 2000;
/// As base64 this is less than 1 MB, the most that Claude Desktop accepts from a tool.
const MAX_JPEG_BYTES: usize = 700_000;
/// The most pixels decoded. A file of a few hundred bytes can claim to have far more, and decoding,
/// turning and shrinking them takes several times their size in memory, and seconds.
const MAX_PIXELS: u64 = 64_000_000;
/// The most pixel data decoded: four bytes for each of them.
const MAX_DECODED_BYTES: u64 = 4 * MAX_PIXELS;
/// The longest side a JPEG can have.
const MAX_SOURCE_SIDE: u32 = 65_535;

/// The part of an upright receipt to show, in percent of its width and height.
#[derive(Clone, Copy)]
pub(crate) struct Area {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
}

pub(crate) struct ReceiptImage {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// The size of the whole receipt, turned upright.
    pub full_width: u32,
    pub full_height: u32,
}

/// The part of a receipt in `area`, upright and small enough to send. It has none of the photo's metadata, such as the place where it was taken.
pub(crate) fn receipt_image(
    content: &[u8],
    format: ImageFormat,
    area: Area,
) -> Result<ReceiptImage> {
    shown_part(decode(content, format)?, area)
}

/// The part of an upright image in `area`, small enough to send.
pub(crate) fn shown_part(mut image: DynamicImage, area: Area) -> Result<ReceiptImage> {
    let (full_width, full_height) = (image.width(), image.height());
    let (x, width) = part(full_width, area.left, area.right);
    let (y, height) = part(full_height, area.top, area.bottom);
    if (width, height) != (full_width, full_height) {
        image = image.crop_imm(x, y, width, height);
    }

    // Before shrinking, which would mix the hidden colour of transparent pixels into the others.
    let mut image = DynamicImage::ImageRgb8(on_white(image));

    let mut side = MAX_SIDE;
    loop {
        if image.width().max(image.height()) > side {
            image = image.resize(side, side, FilterType::CatmullRom);
        }
        for quality in [85, 70, 50] {
            let mut jpeg = Vec::new();
            JpegEncoder::new_with_quality(&mut jpeg, quality).encode_image(&image)?;
            if jpeg.len() <= MAX_JPEG_BYTES {
                return Ok(ReceiptImage {
                    jpeg,
                    width: image.width(),
                    height: image.height(),
                    full_width,
                    full_height,
                });
            }
        }
        side = side * 3 / 4;
    }
}

fn decode(content: &[u8], format: ImageFormat) -> Result<DynamicImage> {
    let unreadable = |e| anyhow!("the image of the receipt cannot be read: {e}");
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_SIDE);
    limits.max_image_height = Some(MAX_SOURCE_SIDE);
    limits.max_alloc = Some(MAX_DECODED_BYTES);
    let mut reader = ImageReader::with_format(Cursor::new(content), format);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(unreadable)?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > MAX_PIXELS
        || decoder.total_bytes() > MAX_DECODED_BYTES
    {
        bail!("the image of the receipt has too many pixels to show ({width} × {height})");
    }
    // A damaged orientation is no reason to hide the receipt.
    let orientation = decoder.orientation().ok();
    let mut image = DynamicImage::from_decoder(decoder).map_err(unreadable)?;
    if let Some(orientation) = orientation {
        image.apply_orientation(orientation);
    }
    if image.width() == 0 || image.height() == 0 {
        bail!("the image of the receipt is empty");
    }
    Ok(image)
}

/// The first pixel and the number of pixels from `from` to `to` percent of `length`, at least one.
fn part(length: u32, from: u32, to: u32) -> (u32, u32) {
    let at = |percent: u32| (u64::from(length) * u64::from(percent) / 100) as u32;
    let first = at(from).min(length - 1);
    (first, at(to).min(length).saturating_sub(first).max(1))
}

/// JPEG has no transparency: without a background, black text on a transparent one disappears.
fn on_white(image: DynamicImage) -> RgbImage {
    if !image.color().has_alpha() {
        return image.into_rgb8();
    }
    let rgba = image.into_rgba8();
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let blend =
            |c: u8| ((u32::from(c) * u32::from(a) + 255 * (255 - u32::from(a)) + 127) / 255) as u8;
        image::Rgb([r, g, b].map(blend))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, Rgba, RgbaImage};

    const WHOLE: Area = area(0, 0, 100, 100);

    const fn area(left: u32, top: u32, right: u32, bottom: u32) -> Area {
        Area {
            left,
            top,
            right,
            bottom,
        }
    }

    fn encoded(image: impl Into<DynamicImage>, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image.into().write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    fn shown(result: &ReceiptImage) -> RgbImage {
        assert!(result.jpeg.len() <= MAX_JPEG_BYTES);
        let image = image::load_from_memory_with_format(&result.jpeg, ImageFormat::Jpeg)
            .unwrap()
            .to_rgb8();
        assert_eq!(image.dimensions(), (result.width, result.height));
        image
    }

    /// Red above blue.
    fn red_and_blue(width: u32, height: u32) -> RgbImage {
        RgbImage::from_fn(width, height, |_, y| match y < height / 2 {
            true => Rgb([255, 0, 0]),
            false => Rgb([0, 0, 255]),
        })
    }

    fn is_red(pixel: &Rgb<u8>) -> bool {
        pixel[0] > 200 && pixel[2] < 60
    }

    #[test]
    fn a_large_photo_is_shrunk_and_a_small_one_is_not_enlarged() {
        let large = encoded(red_and_blue(3000, 4000), ImageFormat::Jpeg);
        let result = receipt_image(&large, ImageFormat::Jpeg, WHOLE).unwrap();
        assert_eq!((result.width, result.height), (1500, 2000));
        assert_eq!((result.full_width, result.full_height), (3000, 4000));
        shown(&result);

        let small = encoded(red_and_blue(30, 40), ImageFormat::Png);
        let result = receipt_image(&small, ImageFormat::Png, WHOLE).unwrap();
        assert_eq!((result.width, result.height), (30, 40));
    }

    #[test]
    fn the_photo_is_turned_upright_and_loses_its_metadata() {
        // Orientation 3: upside down.
        let exif = b"\xFF\xE1\x00\x22Exif\0\0MM\0\x2A\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x03\0\0\0\0\0\0";
        let mut jpeg = encoded(red_and_blue(100, 200), ImageFormat::Jpeg);
        jpeg.splice(2..2, exif.iter().copied());
        let result = receipt_image(&jpeg, ImageFormat::Jpeg, WHOLE).unwrap();
        assert!(!result.jpeg.windows(4).any(|w| w == b"Exif"));
        let image = shown(&result);
        assert!(!is_red(image.get_pixel(50, 20)));
        assert!(is_red(image.get_pixel(50, 180)));
    }

    #[test]
    fn a_part_of_a_long_receipt_is_shown_larger() {
        let long = encoded(red_and_blue(1000, 8000), ImageFormat::Png);
        let whole = receipt_image(&long, ImageFormat::Png, WHOLE).unwrap();
        assert_eq!((whole.width, whole.height), (250, 2000));
        let part = receipt_image(&long, ImageFormat::Png, area(0, 25, 100, 50)).unwrap();
        assert_eq!((part.width, part.height), (1000, 2000));
        assert!(shown(&part).pixels().all(is_red));

        // One pixel is the least there is.
        let flat = encoded(red_and_blue(10, 1), ImageFormat::Png);
        let part = receipt_image(&flat, ImageFormat::Png, area(99, 99, 100, 100)).unwrap();
        assert_eq!((part.width, part.height), (1, 1));

        // Photographed sideways, without an orientation.
        let wide = encoded(red_and_blue(8000, 1000), ImageFormat::Png);
        let part = receipt_image(&wide, ImageFormat::Png, area(50, 0, 75, 50)).unwrap();
        assert_eq!((part.width, part.height), (2000, 500));
        assert!(shown(&part).pixels().all(is_red));
    }

    #[test]
    fn transparency_becomes_white() {
        let clear = RgbaImage::from_pixel(20, 20, Rgba([0, 0, 0, 0]));
        let png = encoded(clear, ImageFormat::Png);
        let result = receipt_image(&png, ImageFormat::Png, WHOLE).unwrap();
        assert!(shown(&result).pixels().all(|p| p[0] > 250));

        // Every other row is black, and becomes an even grey when the image is halved.
        let thin = RgbaImage::from_fn(100, 4000, |_, y| match y % 2 {
            0 => Rgba([0, 0, 0, 255]),
            _ => Rgba([255, 255, 255, 0]),
        });
        let png = encoded(thin, ImageFormat::Png);
        let shown = shown(&receipt_image(&png, ImageFormat::Png, WHOLE).unwrap());
        let grey = shown.get_pixel(25, 1000)[0];
        assert!((118..=138).contains(&grey), "{grey}");
    }

    #[test]
    fn a_photo_that_does_not_compress_still_fits() {
        let mut state = 1u32;
        let noise = RgbImage::from_fn(2000, 2000, |_, _| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            Rgb([(state >> 24) as u8, (state >> 16) as u8, (state >> 8) as u8])
        });
        let png = encoded(noise, ImageFormat::Png);
        shown(&receipt_image(&png, ImageFormat::Png, WHOLE).unwrap());
    }

    #[test]
    fn damaged_and_oversized_images_are_errors() {
        let good = encoded(red_and_blue(100, 100), ImageFormat::Png);
        for bad in [&good[..0], &good[..8], &good[..40], b"\xFF\xD8\xFF\xE0"] {
            for format in [ImageFormat::Png, ImageFormat::Jpeg] {
                assert!(receipt_image(bad, format, WHOLE).is_err());
            }
        }
        // JPEG headers that claim 65 535 × 65 535 and 8 192 × 8 192 pixels.
        let mut huge = encoded(red_and_blue(100, 100), ImageFormat::Jpeg);
        let frame = huge.windows(2).position(|w| w == b"\xFF\xC0").unwrap();
        for side in [0xFFFFu16, 0x2000] {
            huge[frame + 5..frame + 7].copy_from_slice(&side.to_be_bytes());
            huge[frame + 7..frame + 9].copy_from_slice(&side.to_be_bytes());
            let error = receipt_image(&huge, ImageFormat::Jpeg, WHOLE)
                .err()
                .unwrap();
            assert!(error.to_string().contains("too many pixels"), "{error}");
        }
    }
}
