//! JS-facing DTOs. Each mirrors a core record; the `From` conversions keep
//! the mapping in one place so the JS contract stays stable.

use super::*;
use naivault_core as core;
use napi::bindgen_prelude::Buffer;

#[napi(object)]
pub struct NativeTagSummary {
    pub text: String,
    pub caption_type: String,
    pub image_count: u32,
    pub image_ids: Vec<String>,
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
    /// The port the process's hub listens on, used only when this call starts
    /// the hub; every vault of the process shares it. `0` (or omitted), or a
    /// port another program holds, lets the OS pick one.
    pub port: Option<u32>,
    pub password: Option<String>,
    /// `read` (default) or `none`. Write is reserved for a later protocol
    /// version and never enables mutation in this read-only server.
    pub default_access: Option<String>,
    pub item_rules: Option<Vec<NativeServerAccessRule>>,
    /// Reachable from the LAN, not only from loopback.
    pub lan_enabled: Option<bool>,
    /// Vault file name (e.g. `archive.naivl`) the hub's `/v1/info` labels the
    /// vault with. Cosmetic only.
    pub vault_file_name: Option<String>,
    /// Open vaults: require a pairing code for new devices. Omitted keeps
    /// the setting stored in the vault.
    pub pairing_required: Option<bool>,
}

#[napi(object)]
pub struct NativeServerAccessRule {
    pub image_id: String,
    pub access: String,
}

#[napi(object)]
pub struct NativeServerInfo {
    pub running: bool,
    /// What clients address this vault by on the hub: the handshake's
    /// `vault` and every envelope's `x-vault`. New for every mount.
    pub mount_id: Option<String>,
    /// The hub's port, shared by every vault of the process.
    pub port: Option<u32>,
    pub local_address: Option<String>,
    pub network_addresses: Vec<String>,
    pub lan_enabled: bool,
    /// Whether clients log in with the vault password.
    pub auth_required: bool,
    /// How clients log in: `password`, `pairing` or `open`.
    pub auth_mode: String,
    /// The exact name LAN devices see when scanning, set while this vault is
    /// shared on the LAN.
    pub discoverable_as: Option<String>,
    /// The owner session the host app itself uses against this vault: full
    /// read and write, exempt from the LAN access policy, no handshake.
    /// Returned only by the `startServer` call that mounted the vault; never
    /// served over HTTP, so it must not leave the host process either.
    pub owner_session_id: Option<String>,
    /// The owner session's 32-byte key; see `ownerSessionKeys`.
    pub owner_key: Option<Buffer>,
}

impl From<core::server::ServerInfo> for NativeServerInfo {
    fn from(info: core::server::ServerInfo) -> Self {
        Self {
            running: info.running,
            mount_id: info.mount_id,
            port: info.port.map(u32::from),
            local_address: info.local_address,
            network_addresses: info.network_addresses,
            lan_enabled: info.lan_enabled,
            auth_required: info.auth_required,
            auth_mode: info.auth_mode.as_str().to_string(),
            discoverable_as: info.discoverable_as,
            owner_session_id: None,
            owner_key: None,
        }
    }
}

impl From<&core::VaultMount> for NativeServerInfo {
    fn from(mount: &core::VaultMount) -> Self {
        mount.info().into()
    }
}

/// The "Require pairing code" switch and, while it is on, the current code.
#[napi(object)]
pub struct NativePairingStatus {
    pub required: bool,
    /// Pairing applies only to open vaults; password vaults use the password.
    pub available: bool,
    /// The 6-digit code new devices enter, while pairing is required and the
    /// server runs.
    pub code: Option<String>,
    /// Milliseconds until the code is replaced.
    pub expires_in_ms: Option<u32>,
}

impl From<core::server::PairingStatus> for NativePairingStatus {
    fn from(status: core::server::PairingStatus) -> Self {
        Self {
            required: status.required,
            available: status.available,
            code: status.code,
            expires_in_ms: status
                .expires_in
                .map(|left| u32::try_from(left.as_millis()).unwrap_or(u32::MAX)),
        }
    }
}

#[napi(object)]
pub struct NativePairedDevice {
    pub id: String,
    pub name: String,
    /// Unix seconds.
    pub created_at: i64,
    /// Unix seconds of the last login with this device's key.
    pub last_seen: Option<i64>,
}

impl From<core::PairedDeviceRecord> for NativePairedDevice {
    fn from(device: core::PairedDeviceRecord) -> Self {
        Self {
            id: device.id,
            name: device.name,
            created_at: device.created_at,
            last_seen: device.last_seen,
        }
    }
}

/// One LAN hub found by `scanLanHosts`. Replies from several interfaces of
/// the same hub collapse into one entry keyed by `instanceId`.
#[napi(object)]
pub struct NativeHostScanResult {
    /// Base URLs like `http://192.168.1.20:49523`; try each until one connects.
    pub addresses: Vec<String>,
    /// The hub's HTTP port (also embedded in each address).
    pub port: u32,
    /// Stable for one hub run; dedupe scan results with it.
    pub instance_id: String,
    /// Advertised computer name, e.g. `Ramas-MacBook`.
    pub computer_name: String,
    pub protocol_version: u32,
}

impl From<core::discovery::DiscoveredHost> for NativeHostScanResult {
    fn from(host: core::discovery::DiscoveredHost) -> Self {
        Self {
            addresses: host.addresses,
            port: u32::from(host.http_port),
            instance_id: host.instance_id,
            computer_name: host.computer_name,
            protocol_version: u32::from(core::PROTOCOL_VERSION),
        }
    }
}
