//! The `.naivl` SQLite vault, kept only to upgrade old vaults: unlock, the
//! v1 -> v2 -> v3 in-place migration, a schema 3 reader, and the converter
//! to `.nvlhd`. The app never browses a `.naivl`.

pub mod connection;
pub mod convert;
mod crypto;
mod export;
mod migrate;
mod schema;
mod store;

pub use connection::configure_connection;
pub use convert::{
    UpgradeBatch, UpgradePhase, Upgrader, is_legacy_vault, legacy_lock_mode, upgrade, upgraded_path,
};
pub use store::VaultStore;
