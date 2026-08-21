use std::path::Path;
use std::sync::{Arc, Mutex};

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::imageops;
use image::{GenericImageView, ImageEncoder};
use napi::bindgen_prelude::Buffer;
use napi::{Error, Result, Status};
use napi_derive::napi;
use rusqlite::Connection;

use crate::error::StoreError;
use crate::metadata::ImageInput;
use crate::store::{
    CaptionRecord, CategoryRecord, CompressionBatch, CompressionConfig, LockMode, MigrationBatch,
    TagRebuildBatch, ThumbnailPage, ThumbnailRecord, ThumbnailSummaryCategoryMode,
    ThumbnailSummaryFilter, ThumbnailSummaryPage, ThumbnailSummarySort, VaultStore,
};

mod connection;
mod discovery;
mod errors;
mod server;
mod thumbnail;
mod types;
mod vault;

#[cfg(test)]
mod tests;

pub(crate) use connection::configure_connection;
pub(crate) use errors::*;
pub(crate) use types::native_category;

pub use discovery::scan_lan_vaults;
pub use thumbnail::generate_thumbnail_payload;
pub use types::*;
pub use vault::NativeVaultStore;
