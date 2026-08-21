use super::*;

#[napi(object)]
pub struct NativeCaption {
    pub id: String,
    pub image_id: String,
    pub text: String,
    pub caption_type: String,
}

#[napi(object)]
pub struct NativeCategory {
    pub id: String,
    pub title: String,
    pub image_count: Option<u32>,
}

#[napi(object)]
pub struct NativeTagSummary {
    pub text: String,
    pub caption_type: String,
    pub image_count: u32,
    pub image_ids: Vec<String>,
}

#[napi(object)]
pub struct NativeThumbnail {
    pub id: String,
    pub thumbnail: Buffer,
    pub created_at: i64,
    pub captions: Vec<NativeCaption>,
    pub categories: Vec<NativeCategory>,
}

#[napi(object)]
pub struct NativeThumbnailPage {
    pub items: Vec<NativeThumbnail>,
    pub total: u32,
    pub next_offset: Option<u32>,
}

#[napi(object)]
pub struct NativeThumbnailSummary {
    pub id: String,
    pub created_at: i64,
    pub primary_caption: Option<String>,
    pub search_text: String,
    pub categories: Vec<NativeCategory>,
}

#[napi(object)]
pub struct NativeThumbnailSummaryPage {
    pub items: Vec<NativeThumbnailSummary>,
    pub total: u32,
    pub next_offset: Option<u32>,
}

#[napi(object)]
pub struct NativeThumbnailFilter {
    pub min_created_at: Option<i64>,
    pub sort: Option<String>,
    pub category_mode: Option<String>,
    pub category_ids: Option<Vec<String>>,
    pub caption_type: Option<String>,
    pub caption_text: Option<String>,
}

#[napi(object)]
pub struct NativeMigrationBatch {
    pub schema_version: u32,
    pub processed: u32,
    pub remaining: u32,
    pub total: u32,
    pub finalized: bool,
}

#[napi(object)]
pub struct NativeTagRebuildBatch {
    pub processed: u32,
    pub remaining: u32,
    pub total: u32,
    pub finalized: bool,
}

#[napi(object)]
pub struct NativeCompressionConfig {
    pub algorithm: String,
    pub original_vault_size: Option<i64>,
    pub original_payload_bytes: i64,
    pub stored_payload_bytes: i64,
}

#[napi(object)]
pub struct NativeCompressionBatch {
    pub processed: u32,
    pub remaining: u32,
    pub total: u32,
    pub finalized: bool,
    pub queued_items: u32,
    pub queued_bytes: i64,
}

/// The host passes the active vault password so every client must independently
/// authenticate before receiving a short-lived bearer token. The server keeps
/// only a hash for its lifetime.
#[napi(object)]
pub struct NativeServerConfig {
    /// `0` (or omitted) asks the OS for an available port.
    pub port: Option<u32>,
    pub password: Option<String>,
    /// `read` (default) or `none`. Write is reserved for a later protocol
    /// version and never enables mutation in this read-only server.
    pub default_access: Option<String>,
    pub item_rules: Option<Vec<NativeServerAccessRule>>,
    /// Bind only to loopback unless the host explicitly opens the vault to LAN.
    pub lan_enabled: Option<bool>,
}

#[napi(object)]
pub struct NativeServerAccessRule {
    pub image_id: String,
    /// `none` or `read`.
    pub access: String,
}

#[napi(object)]
pub struct NativeServerInfo {
    pub running: bool,
    pub port: Option<u32>,
    pub local_address: Option<String>,
    pub network_addresses: Vec<String>,
    pub lan_enabled: bool,
    pub auth_required: bool,
}

/// One LAN vault found by `scanLanVaults`. Replies from several interfaces of
/// the same server collapse into one entry keyed by `instanceId`.
#[napi(object)]
pub struct NativeVaultScanResult {
    /// Base URLs like `http://192.168.1.20:49523`; try each until one connects.
    pub addresses: Vec<String>,
    /// HTTP port of the vault server (also embedded in each address).
    pub port: u32,
    /// Stable for one server run; dedupe scan results with it.
    pub instance_id: String,
    pub auth_required: bool,
    pub protocol_version: u32,
}

impl From<CompressionConfig> for NativeCompressionConfig {
    fn from(config: CompressionConfig) -> Self {
        Self {
            algorithm: config.algorithm.to_string(),
            original_vault_size: config.original_vault_size,
            original_payload_bytes: config.original_payload_bytes,
            stored_payload_bytes: config.stored_payload_bytes,
        }
    }
}

impl From<CompressionBatch> for NativeCompressionBatch {
    fn from(batch: CompressionBatch) -> Self {
        Self {
            processed: batch.processed,
            remaining: batch.remaining,
            total: batch.total,
            finalized: batch.finalized,
            queued_items: batch.queued_items,
            queued_bytes: batch.queued_bytes,
        }
    }
}

impl From<MigrationBatch> for NativeMigrationBatch {
    fn from(batch: MigrationBatch) -> Self {
        Self {
            schema_version: batch.schema_version,
            processed: batch.processed,
            remaining: batch.remaining,
            total: batch.total,
            finalized: batch.finalized,
        }
    }
}

impl From<TagRebuildBatch> for NativeTagRebuildBatch {
    fn from(batch: TagRebuildBatch) -> Self {
        Self {
            processed: batch.processed,
            remaining: batch.remaining,
            total: batch.total,
            finalized: batch.finalized,
        }
    }
}

#[napi(object)]
pub struct NativeFullImage {
    pub image_id: String,
    pub mime_type: String,
    pub data: Buffer,
}

pub(crate) fn native_category(category: CategoryRecord) -> NativeCategory {
    NativeCategory {
        id: category.id,
        title: category.title,
        image_count: category.image_count,
    }
}
