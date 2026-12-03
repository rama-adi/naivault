//! The NaiVault model on an NVLHD container: one object per image (kind =
//! its MIME type), streams `image` and `thumb`, metadata `novelai` (the
//! NovelAI comment JSON), caption tokens as tags (namespace = caption type),
//! categories as collections, and paired devices in an application table.

use std::path::Path;

use nvlhd::{Container, CreateOptions, Encoded, KdfParams, NewKey, OpenOptions, Reader, Unlock};
use zeroize::Zeroizing;

use crate::error::StoreError;
use crate::png;
use crate::records::{CategoryRecord, DEVICE_KEY_LEN, LockMode};

pub(crate) const IMAGE_STREAM: &str = "image";
pub(crate) const THUMB_STREAM: &str = "thumb";
pub(crate) const METADATA: &str = "novelai";

pub(crate) const COMPRESSION_KEY: &str = "naivault.compression";
pub(crate) const ORIGINAL_SIZE_KEY: &str = "naivault.original_vault_size";
pub(crate) const PAIRING_REQUIRED_KEY: &str = "naivault.pairing_required";
/// The `.naivl` a converted vault came from, by vault id (resumable
/// conversions match on it).
pub const CONVERTED_FROM_KEY: &str = "naivault.converted_from_vault_id";

/// Authenticated NVLHD application identifier written to every NaiVault
/// container superblock and verified on open.
pub const NAIVAULT_APP_ID: [u8; 16] = *b"NAIVAULT-V1\0\0\0\0\0";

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
        let c = Container::create(
            path,
            key,
            CreateOptions {
                app_id: NAIVAULT_APP_ID,
                ..CreateOptions::default()
            },
        )?;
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
        let options = OpenOptions {
            expected_app_id: options.expected_app_id.or(Some(NAIVAULT_APP_ID)),
            ..options
        };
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
                    ) WITHOUT ROWID;
                    CREATE TABLE IF NOT EXISTS tag_rebuild_pending (
                        image_id TEXT PRIMARY KEY
                    ) WITHOUT ROWID;",
                ),
                _ => Err(nvlhd::Error::Unsupported("unknown vault schema step")),
            })?;
        } else if c.app_schema_version()? != APP_SCHEMA_VERSION {
            return Err(StoreError::ReadOnly);
        }
        Ok(Self { c })
    }

    /// Opens a concurrent read-only handle over this vault's container.
    /// Readers run in parallel across threads via SQLite WAL + lock-free
    /// encrypted arena `pread` without contending on the writer handle.
    pub fn reader(&self) -> Result<VaultReader> {
        Ok(VaultReader {
            r: self.c.reader()?,
        })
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

/// Concurrent read-only handle to an open [`Vault`], backed by `nvlhd::Reader`.
///
/// Compile-time read-only and `Send`: multiple threads can read thumbnails,
/// full images, metadata, categories, and device keys in parallel without
/// acquiring the writer mutex. Must be dropped before [`Vault::close`].
pub struct VaultReader {
    pub(crate) r: Reader,
}

impl VaultReader {
    /// Reads an image's thumbnail into `out` (clearing `out` first).
    pub fn load_thumbnail_into(&self, image_id: &str, out: &mut Vec<u8>) -> Result<bool> {
        match self.r.read_stream_into(image_id, THUMB_STREAM, out) {
            Ok(()) => Ok(true),
            Err(nvlhd::Error::NotFound(_)) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// Reads the full image stream into `out` (clearing `out` first) and
    /// returns `(mime_type, created_at)`.
    pub fn load_full_image_into(&self, image_id: &str, out: &mut Vec<u8>) -> Result<(String, i64)> {
        let object = self
            .r
            .object(image_id)?
            .ok_or(StoreError::NotFound("image"))?;
        self.r.read_stream_into(image_id, IMAGE_STREAM, out)?;
        Ok((object.kind, object.created_at))
    }

    /// Reads the full image stream into `out` and, when `with_metadata` is
    /// true and the image is a PNG lacking its NovelAI comment chunk, splices
    /// the stored metadata JSON in place before `IEND` with zero `IDAT` CRC
    /// recomputation.
    pub fn load_full_image_export_into(
        &self,
        image_id: &str,
        with_metadata: bool,
        out: &mut Vec<u8>,
    ) -> Result<(String, i64)> {
        let (kind, created_at) = self.load_full_image_into(image_id, out)?;
        if with_metadata
            && png::is_png(out)
            && let Some(json) = self.load_image_metadata_json(image_id)?
        {
            let _ = png::attach_metadata_in_place(out, &json);
        }
        Ok((kind, created_at))
    }

    pub fn load_image_metadata_json(&self, image_id: &str) -> Result<Option<String>> {
        self.r
            .meta(image_id, METADATA)?
            .map(|bytes| {
                String::from_utf8(bytes).map_err(|_| StoreError::InvalidMetadata("utf8 decode"))
            })
            .transpose()
    }

    pub fn load_categories(&self) -> Result<Vec<CategoryRecord>> {
        Ok(self
            .r
            .collections()?
            .into_iter()
            .map(|collection| CategoryRecord {
                id: collection.id,
                title: collection.title,
                created_at: collection.created_at,
                image_count: Some(collection.object_count as u32),
            })
            .collect())
    }

    pub fn paired_device_key(&self, id: &str) -> Result<Option<Zeroizing<[u8; DEVICE_KEY_LEN]>>> {
        let rows = self.r.raw_query(
            "SELECT key FROM paired_devices WHERE id = ?1",
            [id],
            |row| row.get::<_, Vec<u8>>(0),
        )?;
        let Some(plain) = rows.into_iter().next().map(Zeroizing::new) else {
            return Ok(None);
        };
        let key: [u8; DEVICE_KEY_LEN] = plain
            .as_slice()
            .try_into()
            .map_err(|_| StoreError::InvalidMetadata("paired device key length"))?;
        Ok(Some(Zeroizing::new(key)))
    }

    pub(crate) fn read_stream_encoded(
        &self,
        image_id: &str,
        name: &str,
    ) -> Result<Option<Encoded>> {
        match self.r.read_stream_encoded(image_id, name) {
            Ok(encoded) => Ok(Some(encoded)),
            Err(nvlhd::Error::NotFound(_)) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}
