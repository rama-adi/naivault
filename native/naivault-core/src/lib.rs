//! Pure-Rust NaiVault engine: encrypted SQLite vault store, thumbnail
//! generation, and the embedded HTTP + LAN discovery server. No Node, no
//! Electron — the napi wrapper (`naivault-node`) and the headless CLI
//! (`naivault-cli`) are both thin layers over this crate.

pub mod connection;
pub mod crypto;
pub mod discovery;
pub mod error;
pub mod metadata;
pub mod schema;
pub mod server;
pub mod store;
pub mod transport;

pub use connection::{configure_connection, remove_vault_files};
pub use error::StoreError;
pub use metadata::ImageInput;
pub use server::{
    PROTOCOL_VERSION, ServerConfig, ServerEventReceiver, ServerEventSender, ServerInfo,
};
pub use store::{
    CaptionRecord, CategoryRecord, CompressionBatch, CompressionConfig, LockMode, MigrationBatch,
    PairedDeviceRecord, TagRebuildBatch, ThumbnailSummaryCategoryMode, ThumbnailSummaryFilter,
    ThumbnailSummaryPage, ThumbnailSummarySort, VaultStore,
};
