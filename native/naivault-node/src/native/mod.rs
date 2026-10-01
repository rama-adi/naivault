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
pub use vault::NativeVaultStore;

/// Broadcast-probes the LAN for running vault servers and waits up to
/// `timeoutMs` (default 2000) for replies. Only servers started with
/// `lanEnabled: true` answer; each result carries every reachable base URL,
/// plus whether clients log in with the vault password. Probes go
/// to every discovery port on every local subnet broadcast address, so a vault
/// whose primary port is occupied stays findable and multi-subnet hosts stay
/// reachable.
#[napi]
pub fn scan_lan_vaults(timeout_ms: Option<u32>) -> Result<Vec<NativeVaultScanResult>> {
    let timeout = std::time::Duration::from_millis(u64::from(timeout_ms.unwrap_or(2_000)));
    core::discovery::scan_lan_vaults(timeout)
        .map(|vaults| vaults.into_iter().map(Into::into).collect())
        .map_err(map_store_error)
}

/// Map a JS server config onto the core config. The JS contract speaks u32
/// ports; narrow them into the TCP range here so core stays honest with u16.
pub(crate) fn js_server_config(config: NativeServerConfig) -> Result<core::server::ServerConfig> {
    let port = match config.port {
        None | Some(0) => None,
        Some(port) => Some(u16::try_from(port).map_err(|_| {
            code_error("invalid_vault", format!("server port out of range: {port}"))
        })?),
    };
    Ok(core::server::ServerConfig {
        port,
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
        events: None,
    })
}
