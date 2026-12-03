//! Gallery thumbnails: PNG, at most `THUMBNAIL_MAX_EDGE` on the long side
//! and `THUMBNAIL_MAX_BYTES` (else retried at 256 px with best compression).

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{GenericImageView, ImageEncoder};

use crate::error::StoreError;

pub const THUMBNAIL_MAX_EDGE: u32 = 384;
pub const THUMBNAIL_MAX_BYTES: usize = 512 * 1024;

pub fn generate(png: &[u8], max_edge: u32, max_bytes: usize) -> Result<Vec<u8>, StoreError> {
    if max_edge == 0 || max_bytes == 0 {
        return Err(StoreError::InvalidImage(
            "invalid thumbnail dimensions".into(),
        ));
    }
    let decoded = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .map_err(|error| StoreError::InvalidImage(format!("decode png failed: {error}")))?;
    let thumbnail = resize_to_fit(decoded, max_edge);
    let encoded = encode_png(&thumbnail, CompressionType::Default)?;
    if encoded.len() <= max_bytes {
        return Ok(encoded);
    }
    encode_png(&resize_to_fit(thumbnail, 256), CompressionType::Best)
}

fn resize_to_fit(image: image::DynamicImage, max_edge: u32) -> image::DynamicImage {
    let (width, height) = image.dimensions();
    if width <= max_edge && height <= max_edge {
        return image;
    }
    let ratio = max_edge as f32 / width.max(height) as f32;
    let target_width = ((width as f32 * ratio).round() as u32).max(1);
    let target_height = ((height as f32 * ratio).round() as u32).max(1);
    image.resize_exact(
        target_width,
        target_height,
        image::imageops::FilterType::Lanczos3,
    )
}

fn encode_png(
    image: &image::DynamicImage,
    compression: CompressionType,
) -> Result<Vec<u8>, StoreError> {
    let mut output = Vec::new();
    let encoder = PngEncoder::new_with_quality(&mut output, compression, FilterType::Sub);
    if image.color().has_alpha() {
        let rgba = image.to_rgba8();
        let (width, height) = rgba.dimensions();
        encoder
            .write_image(rgba.as_raw(), width, height, image::ColorType::Rgba8.into())
            .map_err(|error| StoreError::InvalidImage(format!("encode png failed: {error}")))?;
    } else {
        let rgb = image.to_rgb8();
        let (width, height) = rgb.dimensions();
        encoder
            .write_image(rgb.as_raw(), width, height, image::ColorType::Rgb8.into())
            .map_err(|error| StoreError::InvalidImage(format!("encode png failed: {error}")))?;
    }
    Ok(output)
}
