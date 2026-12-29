//! Makes the copy of a receipt photo that an AI assistant sees. The stored receipt is not changed.

use std::io::Cursor;

use anyhow::{anyhow, bail, Result};
use image::{
    codecs::jpeg::JpegEncoder, imageops::FilterType, DynamicImage, ImageDecoder, ImageFormat,
    ImageReader, Limits, RgbImage,
};

/// Claude refuses larger images when a conversation has many of them, and others shrink them.
const MAX_SIDE: u32 = 2000;
/// As base64 this is less than 1 MB, the most that Claude Desktop accepts from a tool.
const MAX_JPEG_BYTES: usize = 700_000;
/// The most pixel data decoded, enough for a photo of 130 megapixels. A small file can claim to be
/// far larger.
const MAX_DECODED_BYTES: u64 = 400 * 1024 * 1024;
/// The longest side a JPEG can have.
const MAX_SOURCE_SIDE: u32 = 65_535;

pub(crate) struct ReceiptImage {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// The size of the whole receipt, turned upright.
    pub full_width: u32,
    pub full_height: u32,
}

/// The rows of a receipt from `top` to `bottom` percent of its height, upright and small enough to
/// send. It has none of the photo's metadata, such as the place where it was taken.
pub(crate) fn receipt_image(
    content: &[u8],
    format: ImageFormat,
    top: u32,
    bottom: u32,
) -> Result<ReceiptImage> {
    if top >= bottom || bottom > 100 {
        bail!("'top_percent' must be less than 'bottom_percent', and both 0 to 100");
    }
    let mut image = decode(content, format)?;
    let (full_width, full_height) = (image.width(), image.height());
    let first = share(full_height, top).min(full_height - 1);
    let rows = share(full_height, bottom).saturating_sub(first).max(1);
    if rows < full_height {
        image = image.crop_imm(0, first, full_width, rows);
    }

    let mut side = MAX_SIDE;
    loop {
        if image.width().max(image.height()) > side {
            image = image.resize(side, side, FilterType::CatmullRom);
        }
        let rgb = on_white(&image);
        for quality in [85, 70, 50] {
            let mut jpeg = Vec::new();
            JpegEncoder::new_with_quality(&mut jpeg, quality).encode_image(&rgb)?;
            if jpeg.len() <= MAX_JPEG_BYTES {
                return Ok(ReceiptImage {
                    jpeg,
                    width: rgb.width(),
                    height: rgb.height(),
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
    if decoder.total_bytes() > MAX_DECODED_BYTES {
        bail!("the image of the receipt has too many pixels to show");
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

fn share(height: u32, percent: u32) -> u32 {
    (u64::from(height) * u64::from(percent) / 100) as u32
}

/// JPEG has no transparency: without a background, black text on a transparent one disappears.
fn on_white(image: &DynamicImage) -> RgbImage {
    if !image.color().has_alpha() {
        return image.to_rgb8();
    }
    let rgba = image.to_rgba8();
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
        let result = receipt_image(&large, ImageFormat::Jpeg, 0, 100).unwrap();
        assert_eq!((result.width, result.height), (1500, 2000));
        assert_eq!((result.full_width, result.full_height), (3000, 4000));
        shown(&result);

        let small = encoded(red_and_blue(30, 40), ImageFormat::Png);
        let result = receipt_image(&small, ImageFormat::Png, 0, 100).unwrap();
        assert_eq!((result.width, result.height), (30, 40));
    }

    #[test]
    fn the_photo_is_turned_upright_and_loses_its_metadata() {
        // Orientation 3: upside down.
        let exif = b"\xFF\xE1\x00\x22Exif\0\0MM\0\x2A\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x03\0\0\0\0\0\0";
        let mut jpeg = encoded(red_and_blue(100, 200), ImageFormat::Jpeg);
        jpeg.splice(2..2, exif.iter().copied());
        let result = receipt_image(&jpeg, ImageFormat::Jpeg, 0, 100).unwrap();
        assert!(!result.jpeg.windows(4).any(|w| w == b"Exif"));
        let image = shown(&result);
        assert!(!is_red(image.get_pixel(50, 20)));
        assert!(is_red(image.get_pixel(50, 180)));
    }

    #[test]
    fn a_part_of_a_long_receipt_is_shown_larger() {
        let long = encoded(red_and_blue(1000, 8000), ImageFormat::Png);
        let whole = receipt_image(&long, ImageFormat::Png, 0, 100).unwrap();
        assert_eq!((whole.width, whole.height), (250, 2000));
        let part = receipt_image(&long, ImageFormat::Png, 25, 50).unwrap();
        assert_eq!((part.width, part.height), (1000, 2000));
        assert!(shown(&part).pixels().all(is_red));

        // One row is the least there is.
        let flat = encoded(red_and_blue(10, 1), ImageFormat::Png);
        let part = receipt_image(&flat, ImageFormat::Png, 99, 100).unwrap();
        assert_eq!((part.width, part.height), (10, 1));

        for (top, bottom) in [(50, 50), (60, 40), (0, 101)] {
            assert!(receipt_image(&long, ImageFormat::Png, top, bottom).is_err());
        }
    }

    #[test]
    fn transparency_becomes_white() {
        let clear = RgbaImage::from_pixel(20, 20, Rgba([0, 0, 0, 0]));
        let png = encoded(clear, ImageFormat::Png);
        let result = receipt_image(&png, ImageFormat::Png, 0, 100).unwrap();
        assert!(shown(&result).pixels().all(|p| p[0] > 250));
    }

    #[test]
    fn a_photo_that_does_not_compress_still_fits() {
        let mut state = 1u32;
        let noise = RgbImage::from_fn(2000, 2000, |_, _| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            Rgb([(state >> 24) as u8, (state >> 16) as u8, (state >> 8) as u8])
        });
        let png = encoded(noise, ImageFormat::Png);
        shown(&receipt_image(&png, ImageFormat::Png, 0, 100).unwrap());
    }

    #[test]
    fn damaged_and_oversized_images_are_errors() {
        let good = encoded(red_and_blue(100, 100), ImageFormat::Png);
        for bad in [&good[..0], &good[..8], &good[..40], b"\xFF\xD8\xFF\xE0"] {
            for format in [ImageFormat::Png, ImageFormat::Jpeg] {
                assert!(receipt_image(bad, format, 0, 100).is_err());
            }
        }
        // A JPEG header that claims 65 535 × 65 535 pixels.
        let mut huge = encoded(red_and_blue(100, 100), ImageFormat::Jpeg);
        let frame = huge.windows(2).position(|w| w == b"\xFF\xC0").unwrap();
        huge[frame + 5..frame + 9].fill(0xFF);
        assert!(receipt_image(&huge, ImageFormat::Jpeg, 0, 100).is_err());
    }
}
