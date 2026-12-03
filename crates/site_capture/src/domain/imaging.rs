//! Screenshots: the scaled copies comparisons are scored against, the
//! contact sheets the model sees, side-by-side images and the perceptual
//! similarity of two regions.
//!
//! A full page is far taller than wide, and a model shrinks any image to
//! about 1568 pixels on its long side, so a tall page sent whole would be a
//! sliver. A contact sheet cuts the page into strips laid side by side, so
//! the model sees the whole page at a readable scale in one image.

#[cfg(test)]
mod test;

use std::io::Cursor;

use image::{
    DynamicImage, GenericImage, GenericImageView, ImageFormat, Rgb, RgbImage, imageops,
    imageops::FilterType,
};

use super::color::Rgba;
use super::models::{Rect, Width};

/// The longest side of a sheet the model is shown.
pub const SHEET_MAX: u32 = 1568;
/// Space between strips.
const GUTTER: u32 = 12;
/// The most strips on one sheet.
const MAX_STRIPS: u32 = 8;
/// Largest PNG sent to the model: its base64 stays under the 4 MB the tool
/// media contract allows.
pub const MAX_MODEL_PNG_BYTES: usize = 2_900_000;
/// Tallest screenshot kept, in its own pixels; anything below is cut.
pub const MAX_SHOT_HEIGHT: u32 = 16_000;
/// The gutter's color.
const GUTTER_COLOR: Rgb<u8> = Rgb([208, 208, 208]);
/// The color of an area one side of a comparison does not reach.
const EMPTY_COLOR: Rgb<u8> = Rgb([236, 236, 236]);
/// Quality of the stored copies.
const JPEG_QUALITY: u8 = 80;

/// Why an image could not be read or written.
#[derive(Debug, thiserror::Error)]
pub enum ImageError {
    /// The bytes are not an image.
    #[error("the screenshot could not be read")]
    Unreadable(#[source] image::ImageError),
    /// Writing failed.
    #[error("the image could not be written")]
    Unwritable(#[source] image::ImageError),
}

/// The width a stored copy is scaled to: half for desktop, whole for phone.
pub fn stored_width(width: Width) -> u32 {
    match width {
        Width::Desktop => width.pixels() / 2,
        Width::Phone => width.pixels(),
    }
}

/// Stored pixels per CSS pixel at `width`.
pub fn stored_scale(width: Width) -> f64 {
    f64::from(stored_width(width)) / f64::from(width.pixels())
}

/// Read a PNG or JPEG, cut at [`MAX_SHOT_HEIGHT`].
pub fn decode(bytes: &[u8]) -> Result<RgbImage, ImageError> {
    let image = image::load_from_memory(bytes).map_err(ImageError::Unreadable)?;
    let image = image.to_rgb8();
    if image.height() > MAX_SHOT_HEIGHT {
        return Ok(imageops::crop_imm(&image, 0, 0, image.width(), MAX_SHOT_HEIGHT).to_image());
    }
    Ok(image)
}

/// `image` scaled to `width` pixels wide, keeping its shape.
pub fn scaled_to_width(image: &RgbImage, width: u32) -> RgbImage {
    if image.width() == width || image.width() == 0 {
        return image.clone();
    }
    let height = scaled(image.height(), f64::from(width) / f64::from(image.width()));
    imageops::resize(image, width.max(1), height.max(1), FilterType::Triangle)
}

fn scaled(length: u32, by: f64) -> u32 {
    // Lengths here are at most a few tens of thousands of pixels, so the
    // product fits a u32 again.
    (f64::from(length) * by).round().max(1.0) as u32
}

/// The copy comparisons are scored against: the screenshot at
/// [`stored_width`], as JPEG.
pub fn stored_copy(png: &[u8], width: Width) -> Result<Vec<u8>, ImageError> {
    let image = scaled_to_width(&decode(png)?, stored_width(width));
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, JPEG_QUALITY)
        .encode_image(&image)
        .map_err(ImageError::Unwritable)?;
    Ok(bytes)
}

fn png(image: &RgbImage) -> Result<Vec<u8>, ImageError> {
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(image.clone())
        .write_to(&mut bytes, ImageFormat::Png)
        .map_err(ImageError::Unwritable)?;
    Ok(bytes.into_inner())
}

/// Lay `image` out as strips side by side, no wider than [`SHEET_MAX`] and
/// about as tall, with enough strips that each stays readable.
pub fn sheet(image: &RgbImage) -> RgbImage {
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return RgbImage::from_pixel(1, 1, EMPTY_COLOR);
    }

    // Add strips until one is no taller than a little over the sheet's
    // width; the last strip may be shorter.
    let mut strips = 1;
    let (column, strip_height) = loop {
        let room = SHEET_MAX.saturating_sub(GUTTER * (strips - 1)) / strips;
        let column = width.min(room).max(1);
        let total = scaled(height, f64::from(column) / f64::from(width));
        let strip_height = total.div_ceil(strips);
        if strip_height <= SHEET_MAX + SHEET_MAX / 4 || strips == MAX_STRIPS {
            break (column, strip_height);
        }
        strips += 1;
    };

    let page = scaled_to_width(image, column);
    let sheet_width = column * strips + GUTTER * (strips - 1);
    let mut out = RgbImage::from_pixel(sheet_width, strip_height, GUTTER_COLOR);
    for strip in 0..strips {
        let top = strip * strip_height;
        if top >= page.height() {
            break;
        }
        let rows = strip_height.min(page.height() - top);
        let piece = imageops::crop_imm(&page, 0, top, column, rows).to_image();
        let left = strip * (column + GUTTER);
        // The piece fits by construction; a failed copy leaves gutter color.
        let _ = out.copy_from(&piece, left, 0);
    }
    out
}

/// [`sheet`] as a PNG small enough for the model, scaled down until it fits.
pub fn sheet_png(image: &RgbImage) -> Result<Vec<u8>, ImageError> {
    let mut current = sheet(image);
    for _ in 0..6 {
        let bytes = png(&current)?;
        if bytes.len() <= MAX_MODEL_PNG_BYTES {
            return Ok(bytes);
        }
        let narrower = scaled(current.width(), 0.75);
        current = scaled_to_width(&current, narrower);
    }
    png(&current)
}

/// The original (left) and the rebuild (right) at the same width, top
/// aligned; where one page is shorter, the rest is light gray.
pub fn side_by_side(original: &RgbImage, rebuild: &RgbImage) -> RgbImage {
    let width = original.width().max(1);
    let rebuild = scaled_to_width(rebuild, width);
    let height = original.height().max(rebuild.height()).max(1);
    let mut out = RgbImage::from_pixel(width * 2 + GUTTER, height, EMPTY_COLOR);
    for x in width..width + GUTTER {
        for y in 0..height {
            out.put_pixel(x, y, GUTTER_COLOR);
        }
    }
    let _ = out.copy_from(original, 0, 0);
    let _ = out.copy_from(&rebuild, width + GUTTER, 0);
    out
}

/// The part of `image` under `rect` (in CSS pixels, drawn at `scale`
/// image pixels per CSS pixel), or `None` when nothing of it is on the
/// image.
pub fn region(image: &RgbImage, rect: Rect, scale: f64) -> Option<RgbImage> {
    let to_pixels = |value: i32| (f64::from(value.max(0)) * scale).round() as u32;
    let x = to_pixels(rect.x).min(image.width());
    let y = to_pixels(rect.y).min(image.height());
    let w = to_pixels(rect.w).min(image.width() - x);
    let h = to_pixels(rect.h).min(image.height() - y);
    (w >= 2 && h >= 2).then(|| image.view(x, y, w, h).to_image())
}

/// How alike two regions look, 0 to 1: structure (SSIM over a small
/// grayscale copy) and color (the average of a coarse grid).
pub fn similarity(a: &RgbImage, b: &RgbImage) -> f64 {
    const SIDE: u32 = 48;
    const WINDOW: u32 = 8;
    const COARSE: u32 = 6;

    let gray = |image: &RgbImage| {
        imageops::resize(
            &DynamicImage::ImageRgb8(image.clone()).to_luma8(),
            SIDE,
            SIDE,
            FilterType::Triangle,
        )
    };
    let (ga, gb) = (gray(a), gray(b));

    // Structural similarity per window, averaged.
    let c1 = (0.01f64 * 255.0).powi(2);
    let c2 = (0.03f64 * 255.0).powi(2);
    let mut total = 0.0;
    let mut windows = 0.0;
    for wy in (0..SIDE).step_by(WINDOW as usize) {
        for wx in (0..SIDE).step_by(WINDOW as usize) {
            let mut values = Vec::with_capacity((WINDOW * WINDOW) as usize);
            for y in wy..wy + WINDOW {
                for x in wx..wx + WINDOW {
                    values.push((
                        f64::from(ga.get_pixel(x, y).0[0]),
                        f64::from(gb.get_pixel(x, y).0[0]),
                    ));
                }
            }
            let n = values.len() as f64;
            let mean_a = values.iter().map(|(a, _)| a).sum::<f64>() / n;
            let mean_b = values.iter().map(|(_, b)| b).sum::<f64>() / n;
            let var_a = values
                .iter()
                .map(|(a, _)| (a - mean_a).powi(2))
                .sum::<f64>()
                / n;
            let var_b = values
                .iter()
                .map(|(_, b)| (b - mean_b).powi(2))
                .sum::<f64>()
                / n;
            let cov = values
                .iter()
                .map(|(a, b)| (a - mean_a) * (b - mean_b))
                .sum::<f64>()
                / n;
            total += ((2.0 * mean_a * mean_b + c1) * (2.0 * cov + c2))
                / ((mean_a.powi(2) + mean_b.powi(2) + c1) * (var_a + var_b + c2));
            windows += 1.0;
        }
    }
    let structure = (total / windows).clamp(0.0, 1.0);

    // Color: the average difference of a coarse grid of the two.
    let coarse = |image: &RgbImage| imageops::resize(image, COARSE, COARSE, FilterType::Triangle);
    let (ca, cb) = (coarse(a), coarse(b));
    let distance = ca
        .pixels()
        .zip(cb.pixels())
        .map(|(pa, pb)| {
            let [r, g, b] = pa.0;
            let [r2, g2, b2] = pb.0;
            Rgba { r, g, b, a: 1.0 }.distance(Rgba {
                r: r2,
                g: g2,
                b: b2,
                a: 1.0,
            })
        })
        .sum::<f64>()
        / f64::from(COARSE * COARSE);

    0.6 * structure + 0.4 * (1.0 - distance)
}

/// `image` as a PNG, for a side-by-side file the person opens.
pub fn file_png(image: &RgbImage) -> Result<Vec<u8>, ImageError> {
    png(image)
}
