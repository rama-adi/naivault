//! N-API surface over `naivault-core`. Every type and method here mirrors the
//! JS contract in `index.d.ts`; all vault behavior lives in the core crate.

use naivault_core as core;
use napi::{Error, Result, Status};
use napi_derive::napi;

mod errors;
#[cfg(test)]
mod tests;
mod thumbnail;
mod transport;
mod types;
mod vault;

pub(crate) use errors::*;

pub use thumbnail::{generate_thumbnail_payload, generate_thumbnail_payload_async};
pub use transport::{
    NativeHandshakeTranscript, NativeSessionKeys, Spake2Client, owner_session_keys,
};
pub use types::*;
pub use vault::{
    NativeUpgradeBatch, NativeVaultFileInfo, NativeVaultStore, NativeVaultUpgrader,
    inspect_vault_file,
};

/// Browses the LAN for naivault hubs and waits up to `timeoutMs` (default
/// 2000) for answers. Only hubs sharing at least one vault on the LAN answer;
/// each result carries every reachable base URL. Ask a hub's `/v1/info` which
/// vaults it shares.
#[napi]
pub fn scan_lan_hosts(timeout_ms: Option<u32>) -> Result<Vec<NativeHostScanResult>> {
    let timeout = std::time::Duration::from_millis(u64::from(timeout_ms.unwrap_or(2_000)));
    core::discovery::scan_lan_hosts(timeout)
        .map(|hosts| hosts.into_iter().map(Into::into).collect())
        .map_err(map_store_error)
}

/// The JS contract speaks u32 ports; narrow them into the TCP range here so
/// core stays honest with u16.
pub(crate) fn js_port(port: Option<u32>) -> Result<Option<u16>> {
    match port {
        None | Some(0) => Ok(None),
        Some(port) => u16::try_from(port)
            .map(Some)
            .map_err(|_| code_error("invalid_vault", format!("server port out of range: {port}"))),
    }
}

pub(crate) fn js_mount_config(config: NativeServerConfig) -> core::MountConfig {
    core::MountConfig {
        password: config.password,
        default_access: config.default_access,
        item_rules: config
            .item_rules
            .unwrap_or_default()
            .into_iter()
            .map(|rule| core::server::ServerAccessRule {
                image_id: rule.image_id,
                access: rule.access,
            })
            .collect(),
        lan_enabled: config.lan_enabled.unwrap_or(false),
        vault_file_name: config.vault_file_name,
        pairing_required: config.pairing_required,
    }
}
