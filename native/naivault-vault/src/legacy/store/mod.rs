use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

use crate::error::StoreError;
use crate::legacy::crypto::{
    SALT_LEN, VAULT_KEY_LEN, decrypt_with_key, derive_kek, encrypt_with_key, new_salt,
    new_vault_key,
};
use crate::legacy::schema::{
    CURRENT_SCHEMA_VERSION, REDUNDANT_V2_INDEXES, V2_SCHEMA_VERSION, get_meta, initialize_schema,
    read_backcompat_target, read_fixed_meta, read_schema_version, read_u32_meta, set_meta,
    write_backcompat_target, write_current_schema_version,
};
use crate::metadata::{
    CommentMetadata, ImageInput, extract_base_caption, extract_chara_payload,
    extract_undesired_content, split_caption_tokens,
};
pub use crate::records::*;
pub(crate) use export::{ExportedImage, StoredPayload};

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
mod devices;
mod export;
mod images;
mod journal;
mod link_index;
mod migration;
mod queries;
mod tag_rebuild;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod upgrade_tests;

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
