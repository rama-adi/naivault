//! Reads a schema 3 vault for the `.nvlhd` converter: every record
//! decrypted, payloads still compressed with their stored codec.

use rusqlite::{OptionalExtension, params};

use crate::error::StoreError;
use crate::legacy::crypto::{KdfParams, SALT_LEN, VAULT_KEY_LEN};
use crate::legacy::schema::{get_meta, read_fixed_meta};
use crate::legacy::store::{VaultStore, read_kdf};
use crate::records::{DEVICE_KEY_LEN, LockMode};

/// What unlocks the vault: its key and how that key is stored.
pub(crate) struct KeyMaterial {
    pub vault_key: [u8; VAULT_KEY_LEN],
    /// `(kdf, salt, wrapped key)` for a password vault.
    pub wrapped: Option<(KdfParams, [u8; SALT_LEN], Vec<u8>)>,
}

/// A payload as stored: compressed bytes, codec, plain size if recorded.
pub(crate) struct StoredPayload {
    pub bytes: Vec<u8>,
    pub codec: i64,
    pub original_size: Option<i64>,
}

pub(crate) struct ExportedImage {
    pub id: String,
    pub kind: String,
    pub created_at: i64,
    pub image: StoredPayload,
    pub thumbnail: Option<StoredPayload>,
    pub metadata_json: Option<String>,
    /// `(caption id, chara_idx)` in the v2 tag tables.
    pub caption_links: Vec<(String, Option<i64>)>,
    pub category_ids: Vec<String>,
}

pub(crate) struct ExportedCaption {
    pub id: String,
    pub text: String,
    pub caption_type: String,
    pub created_at: i64,
}

pub(crate) struct ExportedDevice {
    pub id: String,
    pub name: String,
    pub key: [u8; DEVICE_KEY_LEN],
    pub created_at: i64,
    pub last_seen: Option<i64>,
}

impl VaultStore {
    pub(crate) fn key_material(&self) -> Result<KeyMaterial, StoreError> {
        Ok(KeyMaterial {
            vault_key: self.vault_key,
            wrapped: match self.lock_mode()? {
                LockMode::Open => None,
                LockMode::MasterPassword => Some((
                    read_kdf(&self.conn)?,
                    read_fixed_meta::<{ SALT_LEN }>(&self.conn, "kdf_salt")?,
                    get_meta(&self.conn, "vault_key_wrapped")?
                        .ok_or(StoreError::InvalidMetadata("vault_key_wrapped missing"))?,
                )),
            },
        })
    }

    /// `(compression algorithm, original vault size, pairing required)`.
    pub(crate) fn export_settings(
        &self,
    ) -> Result<(Option<String>, Option<String>, bool), StoreError> {
        let text = |key| -> Result<Option<String>, StoreError> {
            get_meta(&self.conn, key)?
                .map(|raw| {
                    String::from_utf8(raw).map_err(|_| StoreError::InvalidMetadata("setting utf8"))
                })
                .transpose()
        };
        Ok((
            text("compression_algorithm")?,
            text("original_vault_size")?,
            self.pairing_required()?,
        ))
    }

    /// Image ids in insertion (rowid) order.
    pub(crate) fn export_image_ids(&self) -> Result<Vec<String>, StoreError> {
        let mut stmt = self.conn.prepare("SELECT id FROM images ORDER BY rowid")?;
        let ids = stmt
            .query_map([], |row| row.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ids)
    }

    /// Categories in insertion order: `(id, title, created_at)`.
    pub(crate) fn export_categories(&self) -> Result<Vec<(String, String, i64)>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, title, created_at FROM categories ORDER BY rowid")?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(|(id, title, created_at)| Ok((id, self.decrypt_string(&title)?, created_at)))
            .collect()
    }

    /// The v2 tag table in insertion order.
    pub(crate) fn export_captions(&self) -> Result<Vec<ExportedCaption>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, text, type, created_at FROM v2_captions ORDER BY rowid")?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(|(id, text, caption_type, created_at)| {
                Ok(ExportedCaption {
                    id,
                    text: self.decrypt_string(&text)?,
                    caption_type,
                    created_at,
                })
            })
            .collect()
    }

    pub(crate) fn export_devices(&self) -> Result<Vec<ExportedDevice>, StoreError> {
        let exists: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM sqlite_schema WHERE type = 'table' AND name = 'paired_devices'",
            [],
            |row| row.get(0),
        )?;
        if exists == 0 {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT id, name, key, created_at, last_seen FROM paired_devices ORDER BY rowid",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(|(id, name, key, created_at, last_seen)| {
                let key = self.decrypt_bytes(&key)?;
                Ok(ExportedDevice {
                    id,
                    name: self.decrypt_string(&name)?,
                    key: key
                        .as_slice()
                        .try_into()
                        .map_err(|_| StoreError::InvalidMetadata("paired device key length"))?,
                    created_at,
                    last_seen,
                })
            })
            .collect()
    }

    pub(crate) fn export_image(&self, id: &str) -> Result<ExportedImage, StoreError> {
        let (
            kind,
            created_at,
            image,
            image_codec,
            image_size,
            legacy_thumb,
            legacy_codec,
            legacy_size,
        ) = self.conn.query_row(
            "SELECT type, created_at, image, image_codec, image_original_size,
                        thumbnail, thumbnail_codec, thumbnail_original_size
                 FROM images WHERE id = ?1",
            params![id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                    row.get::<_, Vec<u8>>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, Option<i64>>(7)?,
                ))
            },
        )?;
        let thumbnail_row: Option<(i64, Option<i64>, Vec<u8>)> = self
            .conn
            .query_row(
                "SELECT codec, original_size, thumbnail FROM image_thumbnails WHERE image_id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let thumbnail = match thumbnail_row {
            Some((codec, original_size, encrypted)) => Some(StoredPayload {
                bytes: self.cipher.decrypt_owned(encrypted)?,
                codec,
                original_size,
            }),
            None if !legacy_thumb.is_empty() => Some(StoredPayload {
                bytes: self.cipher.decrypt_owned(legacy_thumb)?,
                codec: legacy_codec,
                original_size: legacy_size,
            }),
            None => None,
        };
        let mut stmt = self.conn.prepare_cached(
            "SELECT caption_id, chara_idx FROM v2_image_captions WHERE image_id = ?1 ORDER BY rowid",
        )?;
        let caption_links = stmt
            .query_map(params![id], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        let mut stmt = self
            .conn
            .prepare_cached("SELECT category_id FROM category_images WHERE image_id = ?1")?;
        let category_ids = stmt
            .query_map(params![id], |row| row.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        Ok(ExportedImage {
            id: id.to_owned(),
            kind,
            created_at,
            image: StoredPayload {
                bytes: self.cipher.decrypt_owned(image)?,
                codec: image_codec,
                original_size: image_size,
            },
            thumbnail,
            metadata_json: self.load_image_metadata_json(id)?,
            caption_links,
            category_ids,
        })
    }

    /// An image's NovelAI JSON from `v2_image_metadata`.
    pub(crate) fn load_image_metadata_json(
        &self,
        image_id: &str,
    ) -> Result<Option<String>, StoreError> {
        let encrypted: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT metadata_json FROM v2_image_metadata WHERE image_id = ?1",
                params![image_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(encrypted) = encrypted else {
            return Ok(None);
        };
        let compressed = self.decrypt_bytes(&encrypted)?;
        let json = zstd::decode_all(compressed.as_slice())
            .map_err(|_| StoreError::InvalidMetadata("metadata decompress"))?;
        String::from_utf8(json)
            .map(Some)
            .map_err(|_| StoreError::InvalidMetadata("utf8 decode"))
    }
}
