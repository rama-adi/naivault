//! The `.naivl` SQLite store, kept only to upgrade old vaults: unlock, the
//! v1 -> v2 -> v3 batch migrations, and the converter to `.nvlhd`.

pub mod connection;
pub mod convert;
pub mod crypto;
pub mod schema;
pub mod store;

pub use connection::{configure_connection, remove_vault_files};
pub use convert::{
    UpgradeBatch, UpgradePhase, Upgrader, is_legacy_vault, legacy_lock_mode, upgrade, upgraded_path,
};
pub use store::{KdfParams as LegacyKdfParams, VaultStore};
