//! NaiVault's vault: images with their NovelAI metadata, caption tags,
//! categories and paired devices, stored in an NVLHD container (see
//! `docs/nvlhd-format.md`). With the `legacy-import` feature it also opens
//! `.naivl` SQLite vaults, migrates them to schema 3 and converts them.

mod compression;
mod devices;
pub mod error;
pub mod files;
mod gallery;
mod images;
mod import;
pub mod metadata;
pub mod png;
mod records;
mod tags;
pub mod thumbnail;
mod vault;

#[cfg(feature = "legacy-import")]
pub mod legacy;

pub use compression::Algorithm;
pub use error::StoreError;
pub use files::{VaultFileKind, inspect, remove_vault_files};
pub use gallery::MAX_THUMBNAIL_PAGE_SIZE;
pub use images::PreparedImage;
pub use import::WithMetadata;
pub use metadata::ImageInput;
pub use nvlhd;
pub use nvlhd::KdfParams;
pub use records::*;
pub use vault::{
    APP_SCHEMA_VERSION, CONVERTED_FROM_KEY, NAIVAULT_APP_ID, VAULT_FORMAT_VERSION, Vault,
    VaultReader,
};

/// File extension of an NVLHD vault.
pub const VAULT_EXTENSION: &str = "nvlhd";
/// File extension of a legacy SQLite vault.
pub const LEGACY_EXTENSION: &str = "naivl";
