//! JS-facing DTOs. Each mirrors a core record; the `From` conversions keep
//! the mapping in one place so the JS contract stays stable.

use super::*;
use napi::bindgen_prelude::Buffer;
use naivault_core as core;

#[napi(object)]
pub struct NativeCaption {
    pub id: String,
    pub image_id: String,
    pub text: String,
    pub caption_type: String,
}

impl From<core::CaptionRecord> for NativeCaption {
    fn from(caption: core::CaptionRecord) -> Self {
        Self {
            id: caption.id,
            image_id: caption.image_id,
            text: caption.text,
            caption_type: caption.caption_type,
        }
    }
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

impl From<core::MigrationBatch> for NativeMigrationBatch {
    fn from(batch: core::MigrationBatch) -> Self {
        Self {
            schema_version: batch.schema_version,
            processed: batch.processed,
            remaining: batch.remaining,
            total: batch.total,
            finalized: batch.finalized,
        }
    }
}

#[napi(object)]
pub struct NativeTagRebuildBatch {
    pub processed: u32,
    pub remaining: u32,
    pub total: u32,
    pub finalized: bool,
}

impl From<core::TagRebuildBatch> for NativeTagRebuildBatch {
    fn from(batch: core::TagRebuildBatch) -> Self {
        Self {
            processed: batch.processed,
            remaining: batch.remaining,
            total: batch.total,
            finalized: batch.finalized,
        }
    }
}

#[napi(object)]
pub struct NativeCompressionConfig {
    pub algorithm: String,
    pub original_vault_size: Option<i64>,
    pub original_payload_bytes: i64,
    pub stored_payload_bytes: i64,
}

impl From<core::CompressionConfig> for NativeCompressionConfig {
    fn from(config: core::CompressionConfig) -> Self {
        Self {
            algorithm: config.algorithm.to_string(),
            original_vault_size: config.original_vault_size,
            original_payload_bytes: config.original_payload_bytes,
            stored_payload_bytes: config.stored_payload_bytes,
        }
    }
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

impl From<core::CompressionBatch> for NativeCompressionBatch {
    fn from(batch: core::CompressionBatch) -> Self {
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
    /// Vault file name (e.g. `archive.naivl`) shown to LAN scanners that
    /// discover this server. Cosmetic only.
    pub vault_file_name: Option<String>,
}

#[napi(object)]
pub struct NativeServerAccessRule {
    pub image_id: String,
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
    /// The exact name LAN devices see when scanning, set while the server is
    /// running with LAN discovery enabled.
    pub discoverable_as: Option<String>,
    /// Bearer token the host app itself uses against this server: full read
    /// and write, exempt from the LAN access policy. Set while running; never
    /// served over HTTP, so it must not leave the host process either.
    pub owner_token: Option<String>,
}

impl From<core::server::ServerInfo> for NativeServerInfo {
    fn from(info: core::server::ServerInfo) -> Self {
        Self {
            running: info.running,
            port: info.port.map(u32::from),
            local_address: info.local_address,
            network_addresses: info.network_addresses,
            lan_enabled: info.lan_enabled,
            auth_required: info.auth_required,
            discoverable_as: info.discoverable_as,
            owner_token: None,
        }
    }
}

impl From<&core::server::ServerHandle> for NativeServerInfo {
    fn from(handle: &core::server::ServerHandle) -> Self {
        Self {
            owner_token: Some(handle.owner_token().to_string()),
            ..core::server::ServerInfo::from(handle).into()
        }
    }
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
    /// Advertised computer name, e.g. `Ramas-MacBook`.
    pub computer_name: String,
    /// Advertised vault file name, e.g. `archive.naivl`.
    pub file_name: Option<String>,
    pub protocol_version: u32,
}

impl From<core::discovery::DiscoveredVault> for NativeVaultScanResult {
    fn from(vault: core::discovery::DiscoveredVault) -> Self {
        Self {
            addresses: vault.addresses,
            port: u32::from(vault.http_port),
            instance_id: vault.instance_id,
            auth_required: vault.auth_required,
            computer_name: vault.computer_name,
            file_name: vault.file_name,
            protocol_version: u32::from(core::PROTOCOL_VERSION),
        }
    }
}

#[napi(object)]
pub struct NativeFullImage {
    pub image_id: String,
    pub mime_type: String,
    pub data: Buffer,
}

// Page payloads never carry the parent image id; clients pair caption rows
// with the id of the page item that contains them.
pub(crate) fn page_caption(caption: core::CaptionRecord) -> NativeCaption {
    NativeCaption {
        id: caption.id,
        image_id: String::new(),
        text: caption.text,
        caption_type: caption.caption_type,
    }
}

pub(crate) fn native_category(category: core::CategoryRecord) -> NativeCategory {
    NativeCategory {
        id: category.id,
        title: category.title,
        image_count: category.image_count,
    }
}

pub(crate) fn native_thumbnail_page(page: core::ThumbnailPage) -> NativeThumbnailPage {
    NativeThumbnailPage {
        items: page
            .items
            .into_iter()
            .map(|item| NativeThumbnail {
                id: item.id,
                thumbnail: Buffer::from(item.thumbnail),
                created_at: item.created_at,
                captions: item.captions.into_iter().map(page_caption).collect(),
                categories: item.categories.into_iter().map(native_category).collect(),
            })
            .collect(),
        total: page.total as u32,
        next_offset: page.next_offset.map(|value| value as u32),
    }
}

pub(crate) fn native_thumbnail_summary_page(
    page: core::ThumbnailSummaryPage,
) -> NativeThumbnailSummaryPage {
    NativeThumbnailSummaryPage {
        items: page
            .items
            .into_iter()
            .map(|item| NativeThumbnailSummary {
                id: item.id,
                created_at: item.created_at,
                primary_caption: item.primary_caption,
                search_text: item.search_text,
                categories: item.categories.into_iter().map(native_category).collect(),
            })
            .collect(),
        total: page.total as u32,
        next_offset: page.next_offset.map(|value| value as u32),
    }
}

pub(crate) fn parse_thumbnail_filter(
    filter: NativeThumbnailFilter,
) -> Result<core::ThumbnailSummaryFilter> {
    let sort = match filter.sort.as_deref().unwrap_or("newest") {
        "newest" => core::ThumbnailSummarySort::Newest,
        "oldest" => core::ThumbnailSummarySort::Oldest,
        _ => {
            return Err(code_error(
                "invalid_vault",
                "native filtered summary supports only newest or oldest sort",
            ));
        }
    };
    let category_mode = match filter.category_mode.as_deref().unwrap_or("any") {
        "any" => core::ThumbnailSummaryCategoryMode::Any,
        "categorized" => core::ThumbnailSummaryCategoryMode::Categorized,
        "uncategorized" => core::ThumbnailSummaryCategoryMode::Uncategorized,
        "selected_any" => core::ThumbnailSummaryCategoryMode::SelectedAny,
        "selected_all" => core::ThumbnailSummaryCategoryMode::SelectedAll,
        _ => return Err(code_error("invalid_vault", "unknown category filter mode")),
    };
    if filter.caption_type.is_some() != filter.caption_text.is_some() {
        return Err(code_error(
            "invalid_vault",
            "caption type and text must be provided together",
        ));
    }
    Ok(core::ThumbnailSummaryFilter {
        min_created_at: filter.min_created_at,
        sort,
        category_mode,
        category_ids: filter.category_ids.unwrap_or_default(),
        caption_type: filter.caption_type,
        caption_text: filter.caption_text.map(|text| text.trim().to_lowercase()),
        search: None,
    })
}
