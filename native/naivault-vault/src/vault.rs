//! The NaiVault model on an NVLHD container: one object per image (kind =
//! its MIME type), streams `image` and `thumb`, metadata `novelai` (the
//! NovelAI comment JSON), caption tokens as tags (namespace = caption type),
//! categories as collections, and paired devices in an application table.

use std::path::Path;

use nvlhd::{Container, CreateOptions, KdfParams, NewKey, OpenOptions, Unlock};

use crate::error::StoreError;
use crate::records::LockMode;

pub(crate) const IMAGE_STREAM: &str = "image";
pub(crate) const THUMB_STREAM: &str = "thumb";
pub(crate) const METADATA: &str = "novelai";

pub(crate) const COMPRESSION_KEY: &str = "naivault.compression";
pub(crate) const ORIGINAL_SIZE_KEY: &str = "naivault.original_vault_size";
pub(crate) const PAIRING_REQUIRED_KEY: &str = "naivault.pairing_required";
/// The `.naivl` a converted vault came from, by vault id (resumable
/// conversions match on it).
pub const CONVERTED_FROM_KEY: &str = "naivault.converted_from_vault_id";

/// The application schema (`nvlhd_app_settings.app_schema_version`).
pub const APP_SCHEMA_VERSION: u32 = 1;
/// What `schema_version()` reports: the `.naivl` schemas were 1-3.
pub const VAULT_FORMAT_VERSION: u32 = 4;

pub(crate) type Result<T, E = StoreError> = std::result::Result<T, E>;

pub struct Vault {
    pub(crate) c: Container,
}

impl Vault {
    pub fn create(
        path: impl AsRef<Path>,
        lock_mode: LockMode,
        master_password: Option<&str>,
    ) -> Result<Self> {
        Self::create_with_kdf(path, lock_mode, master_password, KdfParams::default())
    }

    pub fn create_with_kdf(
        path: impl AsRef<Path>,
        lock_mode: LockMode,
        master_password: Option<&str>,
        kdf: KdfParams,
    ) -> Result<Self> {
        let key = match (lock_mode, master_password) {
            (LockMode::Open, Some(_)) => return Err(StoreError::UnexpectedPassword),
            (LockMode::MasterPassword, None) => return Err(StoreError::MissingPassword),
            (LockMode::Open, None) => NewKey::Open,
            (LockMode::MasterPassword, Some(password)) => NewKey::Password { password, kdf },
        };
        let c = Container::create(path, key, CreateOptions::default())?;
        Self::from_container(c)
    }

    /// Opens a vault for reading and writing, or only for reading when the
    /// file or its folder cannot be written (writes then fail `ReadOnly`).
    pub fn open(path: impl AsRef<Path>, master_password: Option<&str>) -> Result<Self> {
        let path = path.as_ref();
        match Self::open_with(path, master_password, OpenOptions::default()) {
            Err(error) if error.is_read_only() => Self::open_with(
                path,
                master_password,
                OpenOptions {
                    read_only: true,
                    ..OpenOptions::default()
                },
            ),
            result => result,
        }
    }

    pub fn open_with(
        path: impl AsRef<Path>,
        master_password: Option<&str>,
        options: OpenOptions,
    ) -> Result<Self> {
        let c = Container::open(path, Unlock::from_option(master_password), options)?;
        Self::from_container(c)
    }

    /// Wraps an open container, bringing its application tables up to date.
    pub fn from_container(c: Container) -> Result<Self> {
        if c.is_writable() {
            c.migrate_app(APP_SCHEMA_VERSION, |tx, from| match from {
                0 => tx.raw_execute_batch(
                    "CREATE TABLE IF NOT EXISTS paired_devices (
                        id TEXT PRIMARY KEY,
                        name TEXT NOT NULL,
                        key BLOB NOT NULL,
                        created_at INTEGER NOT NULL,
                        last_seen INTEGER NULL
                    );
                    CREATE TABLE IF NOT EXISTS tag_rebuild_pending (
                        image_id TEXT PRIMARY KEY
                    );",
                ),
                _ => Err(nvlhd::Error::Unsupported("unknown vault schema step")),
            })?;
        } else if c.app_schema_version()? != APP_SCHEMA_VERSION {
            return Err(StoreError::ReadOnly);
        }
        Ok(Self { c })
    }

    /// Drops down to the container API.
    pub fn container(&self) -> &Container {
        &self.c
    }

    pub fn path(&self) -> &Path {
        self.c.path()
    }

    /// Closes the vault cleanly (dropping it does the same, ignoring errors).
    pub fn close(self) -> Result<()> {
        Ok(self.c.close()?)
    }

    pub fn lock_mode(&self) -> Result<LockMode> {
        Ok(if self.c.is_password_protected()? {
            LockMode::MasterPassword
        } else {
            LockMode::Open
        })
    }

    /// A stable, non-secret identifier of this vault, the same for every
    /// copy and preserved by the `.naivl` upgrade: clients key their stored
    /// device credentials by it.
    pub fn vault_id(&self) -> String {
        let digest = self.c.key_fingerprint(b"naivault vault id v1\0");
        base64::Engine::encode(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD,
            &digest[..16],
        )
    }

    pub(crate) fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self.c.app_setting_str(key)?)
    }

    pub(crate) fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        Ok(self
            .c
            .write(|tx| tx.set_app_setting(key, value.as_bytes()))?)
    }

    // ---- the .naivl schema API, kept for the app's migration flow -------

    /// `.nvlhd` vaults have no schema migrations of their own; `.naivl`
    /// schemas were 1-3, so this reports 4.
    pub fn schema_version(&self) -> Result<u32> {
        Ok(VAULT_FORMAT_VERSION)
    }

    pub fn needs_schema_migration(&self) -> Result<bool> {
        Ok(false)
    }

    pub fn backcompat_target(&self) -> Result<Option<u32>> {
        Ok(None)
    }

    pub fn migrate_to_v2(&self, _backcompat_target: Option<u32>) -> Result<u32> {
        Ok(VAULT_FORMAT_VERSION)
    }

    pub fn migrate_to_v2_batch(
        &self,
        _backcompat_target: Option<u32>,
        _limit: usize,
    ) -> Result<crate::records::MigrationBatch> {
        let total = self.c.object_count()? as u32;
        Ok(crate::records::MigrationBatch {
            schema_version: VAULT_FORMAT_VERSION,
            processed: total,
            remaining: 0,
            total,
            finalized: true,
        })
    }
}
