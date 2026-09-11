use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{GenericImageView, ImageEncoder};
use napi::bindgen_prelude::{AsyncTask, Buffer};
use napi::{Env, Result, Task};
use napi_derive::napi;

use super::code_error;

#[napi]
pub fn generate_thumbnail_payload(
    image: Buffer,
    width: u32,
    height: u32,
    max_edge: u32,
    max_bytes: u32,
) -> Result<Buffer> {
    thumbnail_payload(&image, width, height, max_edge, max_bytes).map(Buffer::from)
}

/// Decode, resize, and encode on libuv's worker pool instead of the JS event loop.
#[napi(ts_return_type = "Promise<Buffer>")]
pub fn generate_thumbnail_payload_async(
    image: Buffer,
    width: u32,
    height: u32,
    max_edge: u32,
    max_bytes: u32,
) -> AsyncTask<ThumbnailTask> {
    AsyncTask::new(ThumbnailTask {
        // Own a snapshot so JavaScript cannot mutate pixels during native work.
        image: image.to_vec(),
        width,
        height,
        max_edge,
        max_bytes,
    })
}

pub struct ThumbnailTask {
    image: Vec<u8>,
    width: u32,
    height: u32,
    max_edge: u32,
    max_bytes: u32,
}

impl Task for ThumbnailTask {
    type Output = Vec<u8>;
    type JsValue = Buffer;

    fn compute(&mut self) -> Result<Self::Output> {
        thumbnail_payload(
            &self.image,
            self.width,
            self.height,
            self.max_edge,
            self.max_bytes,
        )
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(Buffer::from(output))
    }
}

fn thumbnail_payload(
    image: &[u8],
    width: u32,
    height: u32,
    max_edge: u32,
    max_bytes: u32,
) -> Result<Vec<u8>> {
    if width == 0 || height == 0 || max_edge == 0 || max_bytes == 0 {
        return Err(code_error("invalid_import", "invalid thumbnail dimensions"));
    }

    let decoded = image::load_from_memory_with_format(image, image::ImageFormat::Png)
        .map_err(|error| code_error("invalid_import", format!("decode png failed: {error}")))?;
    let thumbnail = resize_to_fit(decoded, max_edge);
    let encoded = encode_png(&thumbnail, CompressionType::Default)?;
    if encoded.len() <= max_bytes as usize {
        return Ok(encoded);
    }

    let compacted = resize_to_fit(thumbnail, 256);
    encode_png(&compacted, CompressionType::Best)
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

fn encode_png(image: &image::DynamicImage, compression: CompressionType) -> Result<Vec<u8>> {
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    let mut output = Vec::new();
    let encoder = PngEncoder::new_with_quality(&mut output, compression, FilterType::NoFilter);
    encoder
        .write_image(rgba.as_raw(), width, height, image::ColorType::Rgba8.into())
        .map_err(|error| code_error("invalid_import", format!("encode png failed: {error}")))?;
    Ok(output)
}
