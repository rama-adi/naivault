//! Records the vault API returns. Shared by the NVLHD vault and the legacy
//! `.naivl` store, so the app sees one set of types.

use serde::Serialize;

use crate::error::StoreError;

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

/// One gallery row in [`CompactThumbnailPage`]: `(id, created_at, primary_caption,
/// search_text, category_indices)`.
pub type CompactThumbnailRow = (String, i64, Option<String>, String, Vec<u32>);

/// Wire-compact gallery page: deduplicates category `(id, title)` pairs once
/// per page instead of repeating them on every row, while keeping `search_text`
/// as a single contiguous UTF-8 string per row for fast zero-loop decoding.
#[derive(Debug, Clone, Serialize)]
pub struct CompactThumbnailPage {
    pub items: Vec<CompactThumbnailRow>,
    pub total: usize,
    pub next_offset: Option<usize>,
    /// Deduplicated `(id, title)` categories indexed by each row's `category_indices`.
    pub categories: Vec<(String, String)>,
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

/// A caption filter always carries both type and text; a half-specified filter
/// is unrepresentable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptionFilter {
    pub caption_type: String,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct ThumbnailSummaryFilter {
    pub min_created_at: Option<i64>,
    pub sort: ThumbnailSummarySort,
    pub category_mode: ThumbnailSummaryCategoryMode,
    pub category_ids: Vec<String>,
    pub caption: Option<CaptionFilter>,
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

/// More than any household needs; keeps the table (and the list a host
/// renders) small even if something pairs in a loop.
pub const MAX_PAIRED_DEVICES: usize = 100;
pub const DEVICE_KEY_LEN: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PairedDeviceRecord {
    pub id: String,
    pub name: String,
    /// Unix seconds.
    pub created_at: i64,
    /// Unix seconds of the last login with this device's key, if any.
    pub last_seen: Option<i64>,
}
