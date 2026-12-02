//! NaiVault engine: the embedded HTTP + LAN discovery server (one hub per
//! process, serving every mounted vault on one port) over the vault model in
//! `naivault-vault`. No Node, no Electron — the napi wrapper
//! (`naivault-node`) and the headless CLI (`naivault-cli`) are both thin
//! layers over this crate.

pub mod discovery;
pub mod server;
pub mod transport;

pub use naivault_vault as vault;
pub use naivault_vault::{
    CaptionRecord, CategoryRecord, CompressionBatch, CompressionConfig, ImageInput, LockMode,
    MigrationBatch, PairedDeviceRecord, StoreError, TagRebuildBatch, ThumbnailSummaryCategoryMode,
    ThumbnailSummaryFilter, ThumbnailSummaryPage, ThumbnailSummarySort, Vault, error, metadata,
};
pub use server::{
    Hub, HubConfig, MountConfig, PROTOCOL_VERSION, ServerEventReceiver, ServerEventSender,
    ServerInfo, VaultMount, WeakHub,
};
