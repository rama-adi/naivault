use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

use crate::crypto::{
    SALT_LEN, VAULT_KEY_LEN, decrypt_with_key, derive_kek, encrypt_with_key, new_salt,
    new_vault_key,
};
use crate::error::StoreError;
use crate::metadata::{
    CommentMetadata, ImageInput, extract_base_caption, extract_chara_payload,
    extract_undesired_content, split_caption_tokens,
};
use crate::schema::{
    CURRENT_SCHEMA_VERSION, REDUNDANT_V2_INDEXES, V2_SCHEMA_VERSION, get_meta, initialize_schema,
    read_backcompat_target, read_fixed_meta, read_schema_version, read_u32_meta, set_meta,
    write_backcompat_target, write_current_schema_version,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockMode {
    Open,
    MasterPassword,
}

impl LockMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::MasterPassword => "masterPassword",
        }
    }

    pub fn parse(value: &str) -> Result<Self, StoreError> {
        match value {
            "open" => Ok(Self::Open),
            "masterPassword" => Ok(Self::MasterPassword),
            _ => Err(StoreError::InvalidMetadata("unknown lock mode")),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct KdfParams {
    pub memory_cost_kib: u32,
    pub time_cost: u32,
    pub parallelism: u32,
}

impl Default for KdfParams {
    fn default() -> Self {
        Self {
            memory_cost_kib: 64 * 1024,
            time_cost: 3,
            parallelism: 1,
        }
    }
}

pub struct VaultStore {
    conn: Connection,
    vault_key: [u8; VAULT_KEY_LEN],
    cipher: crypto_helpers::VaultCipher,
    /// Lazily built plaintext caption/category links; see `link_index`.
    link_index: std::cell::RefCell<Option<link_index::LinkIndex>>,
    journal_mode: journal::JournalMode,
}

impl Drop for VaultStore {
    fn drop(&mut self) {
        if self.journal_mode == journal::JournalMode::Wal {
            journal::close_cleanly(&self.conn);
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CaptionRecord {
    pub id: String,
    pub image_id: String,
    pub text: String,
    pub caption_type: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TagSummaryRecord {
    pub text: String,
    pub caption_type: String,
    pub image_count: u32,
    pub image_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CategoryRecord {
    pub id: String,
    pub title: String,
    pub created_at: i64,
    pub image_count: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThumbnailRecord {
    pub id: String,
    /// A CBOR byte string on the wire, not an integer array (about 2x smaller).
    #[serde(with = "serde_bytes")]
    pub thumbnail: Vec<u8>,
    pub created_at: i64,
    pub captions: Vec<CaptionRecord>,
    pub categories: Vec<CategoryRecord>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThumbnailPage {
    pub items: Vec<ThumbnailRecord>,
    pub total: usize,
    pub next_offset: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThumbnailSummaryRecord {
    pub id: String,
    pub created_at: i64,
    pub primary_caption: Option<String>,
    pub search_text: String,
    pub categories: Vec<CategoryRecord>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThumbnailSummaryPage {
    pub items: Vec<ThumbnailSummaryRecord>,
    pub total: usize,
    pub next_offset: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThumbnailSummarySort {
    Newest,
    Oldest,
    /// By primary caption, case-insensitively; ties keep the newest order.
    CaptionAsc,
    CaptionDesc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThumbnailSummaryCategoryMode {
    Any,
    Categorized,
    Uncategorized,
    SelectedAny,
    SelectedAll,
}

#[derive(Debug, Clone)]
pub struct ThumbnailSummaryFilter {
    pub min_created_at: Option<i64>,
    pub sort: ThumbnailSummarySort,
    pub category_mode: ThumbnailSummaryCategoryMode,
    pub category_ids: Vec<String>,
    pub caption_type: Option<String>,
    pub caption_text: Option<String>,
    /// Case-insensitive substring of any caption or category title.
    pub search: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MigrationBatch {
    pub schema_version: u32,
    pub processed: u32,
    pub remaining: u32,
    pub total: u32,
    pub finalized: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct TagRebuildBatch {
    pub processed: u32,
    pub remaining: u32,
    pub total: u32,
    pub finalized: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CompressionConfig {
    pub algorithm: &'static str,
    pub original_vault_size: Option<i64>,
    pub original_payload_bytes: i64,
    pub stored_payload_bytes: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CompressionBatch {
    pub processed: u32,
    pub remaining: u32,
    pub total: u32,
    pub finalized: bool,
    pub queued_items: u32,
    pub queued_bytes: i64,
}

const MAX_THUMBNAIL_PAGE_SIZE: usize = 1000;
const IN_QUERY_CHUNK_SIZE: usize = 300;
const METADATA_COMPRESSION_LEVEL: i32 = 1;

mod auth;
#[cfg(test)]
mod bench;
mod captions;
mod categories;
mod compression;
mod crypto_helpers;
mod images;
mod journal;
mod link_index;
mod migration;
mod queries;
mod tag_rebuild;
#[cfg(test)]
mod tests;

fn unix_timestamp_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn legacy_metadata_json(base_caption: &str, charas_caption: &str) -> Result<String, StoreError> {
    // Legacy v1 rows may hold truncated or hand-edited JSON. Migration must not
    // fail whole batches over one bad row, so unrecoverable payloads degrade to
    // "no character captions" and tag rebuild can repair the index later.
    let charas = serde_json::from_str::<Vec<crate::metadata::CharaCaptionPayload>>(charas_caption)
        .unwrap_or_default()
        .into_iter()
        .map(|row| {
            serde_json::json!({
                "char_caption": row.captions,
                "centers": row.centers.unwrap_or_else(|| serde_json::json!([{ "x": 0.5, "y": 0.5 }]))
            })
        })
        .collect::<Vec<_>>();

    Ok(serde_json::to_string(&serde_json::json!({
        "prompt": base_caption,
        "v4_prompt": {
            "caption": {
                "base_caption": base_caption,
                "char_captions": charas
            },
            "use_coords": false,
            "use_order": true,
            "legacy_uc": false
        },
        "v4_negative_prompt": {
            "caption": {
                "base_caption": "",
                "char_captions": []
            },
            "use_coords": false,
            "use_order": false,
            "legacy_uc": false
        },
        "naivault_backfill": {
            "source_schema_version": 1,
            "lossy": true
        }
    }))?)
}
