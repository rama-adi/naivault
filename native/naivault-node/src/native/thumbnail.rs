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

/// The shared thumbnail code in `naivault-vault`; `width` and `height` are
/// the caller's already-parsed dimensions, checked only for sanity.
fn thumbnail_payload(
    image: &[u8],
    width: u32,
    height: u32,
    max_edge: u32,
    max_bytes: u32,
) -> Result<Vec<u8>> {
    if width == 0 || height == 0 {
        return Err(code_error("invalid_import", "invalid thumbnail dimensions"));
    }
    naivault_core::vault::thumbnail::generate(image, max_edge, max_bytes as usize)
        .map_err(|error| code_error("invalid_import", error.to_string()))
}
