use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

use crate::crypto::{
    VAULT_KEY_LEN, decrypt_with_key, derive_kek, encrypt_with_key, new_salt, new_vault_key,
};
use crate::error::StoreError;
use crate::metadata::{
    CommentMetadata, ImageInput, extract_base_caption, extract_chara_payload,
    extract_undesired_content, split_caption_tokens,
};
use crate::schema::{
    CURRENT_SCHEMA_VERSION, get_meta, initialize_schema, read_backcompat_target, read_fixed_meta,
    read_schema_version, read_u32_meta, set_meta, write_backcompat_target,
    write_current_schema_version,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockMode {
    Open,
    MasterPassword,
}

impl LockMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::MasterPassword => "masterPassword",
        }
    }

    pub fn parse(value: &str) -> Result<Self, StoreError> {
        match value {
            "open" => Ok(Self::Open),
            "masterPassword" => Ok(Self::MasterPassword),
            _ => Err(StoreError::InvalidMetadata("unknown lock mode")),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct KdfParams {
    pub memory_cost_kib: u32,
    pub time_cost: u32,
    pub parallelism: u32,
}

impl Default for KdfParams {
    fn default() -> Self {
        Self {
            memory_cost_kib: 64 * 1024,
            time_cost: 3,
            parallelism: 1,
        }
    }
}

pub struct VaultStore {
    conn: Connection,
    vault_key: [u8; VAULT_KEY_LEN],
}

#[derive(Debug, Clone, Serialize)]
pub struct CaptionRecord {
    pub id: String,
    pub image_id: String,
    pub text: String,
    pub caption_type: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TagSummaryRecord {
    pub text: String,
    pub caption_type: String,
    pub image_count: u32,
    pub image_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CategoryRecord {
    pub id: String,
    pub title: String,
    pub created_at: i64,
    pub image_count: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThumbnailRecord {
    pub id: String,
    pub thumbnail: Vec<u8>,
    pub created_at: i64,
    pub captions: Vec<CaptionRecord>,
    pub categories: Vec<CategoryRecord>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThumbnailPage {
    pub items: Vec<ThumbnailRecord>,
    pub total: usize,
    pub next_offset: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThumbnailSummaryRecord {
    pub id: String,
    pub created_at: i64,
    pub primary_caption: Option<String>,
    pub search_text: String,
    pub categories: Vec<CategoryRecord>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThumbnailSummaryPage {
    pub items: Vec<ThumbnailSummaryRecord>,
    pub total: usize,
    pub next_offset: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MigrationBatch {
    pub schema_version: u32,
    pub processed: u32,
    pub remaining: u32,
    pub total: u32,
    pub finalized: bool,
}

const MAX_THUMBNAIL_PAGE_SIZE: usize = 1000;
const IN_QUERY_CHUNK_SIZE: usize = 300;
const METADATA_COMPRESSION_LEVEL: i32 = 1;

impl VaultStore {
    pub fn create(
        conn: Connection,
        lock_mode: LockMode,
        master_password: Option<&str>,
    ) -> Result<Self, StoreError> {
        Self::create_with_kdf(conn, lock_mode, master_password, KdfParams::default())
    }

    pub fn create_with_kdf(
        conn: Connection,
        lock_mode: LockMode,
        master_password: Option<&str>,
        kdf: KdfParams,
    ) -> Result<Self, StoreError> {
        match (lock_mode, master_password) {
            (LockMode::Open, Some(_)) => return Err(StoreError::UnexpectedPassword),
            (LockMode::MasterPassword, None) => return Err(StoreError::MissingPassword),
            _ => {}
        }

        initialize_schema(&conn)?;
        let vault_key = new_vault_key();

        write_current_schema_version(&conn)?;
        write_backcompat_target(&conn, None)?;
        set_meta(&conn, "lock_mode", lock_mode.as_str().as_bytes())?;
        match lock_mode {
            LockMode::Open => {
                set_meta(&conn, "vault_key_plain", &vault_key)?;
            }
            LockMode::MasterPassword => {
                let password = master_password.ok_or(StoreError::MissingPassword)?;
                let salt = new_salt();
                let kek = derive_kek(password, salt, kdf)?;
                let wrapped = encrypt_with_key(&kek, &vault_key)?;

                set_meta(&conn, "kdf_salt", &salt)?;
                set_meta(
                    &conn,
                    "kdf_memory_cost_kib",
                    &kdf.memory_cost_kib.to_le_bytes(),
                )?;
                set_meta(&conn, "kdf_time_cost", &kdf.time_cost.to_le_bytes())?;
                set_meta(&conn, "kdf_parallelism", &kdf.parallelism.to_le_bytes())?;
                set_meta(&conn, "vault_key_wrapped", &wrapped)?;
            }
        }

        Ok(Self { conn, vault_key })
    }

    pub fn unlock(conn: Connection, master_password: Option<&str>) -> Result<Self, StoreError> {
        initialize_schema(&conn)?;
        let mode_raw = get_meta(&conn, "lock_mode")?
            .ok_or(StoreError::InvalidMetadata("lock_mode missing"))?;
        let mode = LockMode::parse(
            std::str::from_utf8(&mode_raw)
                .map_err(|_| StoreError::InvalidMetadata("lock_mode utf8"))?,
        )?;

        let mut vault_key = [0_u8; VAULT_KEY_LEN];
        match mode {
            LockMode::Open => {
                if master_password.is_some() {
                    return Err(StoreError::PasswordNotExpected);
                }
                let raw = get_meta(&conn, "vault_key_plain")?
                    .ok_or(StoreError::InvalidMetadata("vault_key_plain missing"))?;
                if raw.len() != VAULT_KEY_LEN {
                    return Err(StoreError::InvalidMetadata("vault_key_plain length"));
                }
                vault_key.copy_from_slice(&raw);
            }
            LockMode::MasterPassword => {
                let password = master_password.ok_or(StoreError::MissingPassword)?;
                let salt = read_fixed_meta::<16>(&conn, "kdf_salt")?;
                let memory_cost_kib = read_u32_meta(&conn, "kdf_memory_cost_kib")?;
                let time_cost = read_u32_meta(&conn, "kdf_time_cost")?;
                let parallelism = read_u32_meta(&conn, "kdf_parallelism")?;
                let wrapped = get_meta(&conn, "vault_key_wrapped")?
                    .ok_or(StoreError::InvalidMetadata("vault_key_wrapped missing"))?;
                let kek = derive_kek(
                    password,
                    salt,
                    KdfParams {
                        memory_cost_kib,
                        time_cost,
                        parallelism,
                    },
                )?;
                let plain = decrypt_with_key(&kek, &wrapped)?;
                if plain.len() != VAULT_KEY_LEN {
                    return Err(StoreError::InvalidMetadata("vault_key length"));
                }
                vault_key.copy_from_slice(&plain);
            }
        }

        Ok(Self { conn, vault_key })
    }

    pub fn schema_version(&self) -> Result<u32, StoreError> {
        read_schema_version(&self.conn)
    }

    pub fn needs_schema_migration(&self) -> Result<bool, StoreError> {
        Ok(self.schema_version()? < CURRENT_SCHEMA_VERSION)
    }

    pub fn backcompat_target(&self) -> Result<Option<u32>, StoreError> {
        read_backcompat_target(&self.conn)
    }

    pub fn migrate_to_v2(&self, backcompat_target: Option<u32>) -> Result<u32, StoreError> {
        while !self.migrate_to_v2_batch(backcompat_target, 256)?.finalized {}
        Ok(CURRENT_SCHEMA_VERSION)
    }

    pub fn migrate_to_v2_batch(
        &self,
        backcompat_target: Option<u32>,
        limit: usize,
    ) -> Result<MigrationBatch, StoreError> {
        let total = self.count_images()? as u32;
        if self.schema_version()? >= CURRENT_SCHEMA_VERSION {
            write_backcompat_target(&self.conn, backcompat_target)?;
            if backcompat_target.is_none() {
                self.discard_legacy_v1_metadata()?;
            }
            return Ok(MigrationBatch {
                schema_version: CURRENT_SCHEMA_VERSION,
                processed: total,
                remaining: 0,
                total,
                finalized: true,
            });
        }

        let remaining_before = self.count_pending_v2_metadata()? as u32;
        let batch_limit = limit.max(1) as i64;
        let mut stmt = self.conn.prepare(
            "SELECT id, base_caption, charas_caption
             FROM images
             WHERE id NOT IN (SELECT image_id FROM v2_image_metadata)
             ORDER BY created_at DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![batch_limit], |row| {
            let id: String = row.get(0)?;
            let base_encrypted: Vec<u8> = row.get(1)?;
            let charas_encrypted: Vec<u8> = row.get(2)?;
            Ok((id, base_encrypted, charas_encrypted))
        })?;

        let mut backfill = Vec::new();
        for row in rows {
            let (id, base_encrypted, charas_encrypted) = row?;
            let base_caption = self.decrypt_string(&base_encrypted)?;
            let charas_caption = self.decrypt_string(&charas_encrypted)?;
            let metadata_json = legacy_metadata_json(&base_caption, &charas_caption)?;
            backfill.push((id, metadata_json));
        }
        let batch_len = backfill.len() as u32;
        drop(stmt);

        let tx = self.conn.unchecked_transaction()?;
        for (id, metadata_json) in backfill {
            self.store_metadata_json(&id, &metadata_json)?;
            let parsed: serde_json::Value = serde_json::from_str(&metadata_json)?;
            let base_caption = parsed
                .get("prompt")
                .and_then(|value| value.as_str())
                .unwrap_or_default();
            self.index_v2_caption_tokens(&id, base_caption, "generic", None)?;
            if let Some(charas) = parsed
                .pointer("/v4_prompt/caption/char_captions")
                .and_then(|value| value.as_array())
            {
                for (idx, chara) in charas.iter().enumerate() {
                    let caption = chara
                        .get("char_caption")
                        .and_then(|value| value.as_str())
                        .unwrap_or_default();
                    self.index_v2_caption_tokens(&id, caption, "chara", Some(idx as i64))?;
                }
            }
        }
        tx.commit()?;

        let remaining = remaining_before.saturating_sub(batch_len);
        if remaining == 0 {
            write_current_schema_version(&self.conn)?;
            write_backcompat_target(&self.conn, backcompat_target)?;
            if backcompat_target.is_none() {
                self.discard_legacy_v1_metadata()?;
            }
        }

        Ok(MigrationBatch {
            schema_version: if remaining == 0 {
                CURRENT_SCHEMA_VERSION
            } else {
                self.schema_version()?
            },
            processed: total.saturating_sub(remaining),
            remaining,
            total,
            finalized: remaining == 0,
        })
    }

    pub fn insert_image(&self, input: ImageInput<'_>) -> Result<String, StoreError> {
        let parsed: CommentMetadata = serde_json::from_str(input.metadata_comment_json)?;
        let image_id = match input.id {
            Some(id) => id.to_string(),
            None => Uuid::new_v4().to_string(),
        };
        let created_at = input
            .created_at
            .filter(|v| *v > 0)
            .unwrap_or_else(unix_timestamp_now);

        let base_caption = extract_base_caption(&parsed);
        let undesired_content = extract_undesired_content(&parsed);
        let char_payload = extract_chara_payload(&parsed);
        let legacy_backcompat =
            self.schema_version()? < CURRENT_SCHEMA_VERSION || self.backcompat_target()? == Some(1);
        let char_payload_json = serde_json::to_string(&char_payload)?;

        let encrypted_base =
            self.encrypt_string(if legacy_backcompat { &base_caption } else { "" })?;
        let encrypted_chara = self.encrypt_string(if legacy_backcompat {
            &char_payload_json
        } else {
            "[]"
        })?;
        let encrypted_image = self.encrypt_bytes(input.image_bytes)?;
        let encrypted_thumbnail = self.encrypt_bytes(input.thumbnail_bytes)?;

        let tx = self.conn.unchecked_transaction()?;
        self.conn.execute(
            "INSERT INTO images (id, base_caption, charas_caption, type, image, thumbnail, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                image_id,
                encrypted_base,
                encrypted_chara,
                input.image_type,
                encrypted_image,
                encrypted_thumbnail,
                created_at
            ],
        )?;
        self.store_metadata_json(&image_id, input.metadata_comment_json)?;

        for token in split_caption_tokens(&base_caption) {
            self.insert_caption_link(&image_id, &token, "generic", None, false)?;
            if legacy_backcompat {
                self.insert_caption_link(&image_id, &token, "generic", None, true)?;
            }
        }

        for (idx, row) in char_payload.iter().enumerate() {
            for token in split_caption_tokens(&row.captions) {
                self.insert_caption_link(&image_id, &token, "chara", Some(idx as i64), false)?;
                if legacy_backcompat {
                    self.insert_caption_link(&image_id, &token, "chara", Some(idx as i64), true)?;
                }
            }
        }

        for token in split_caption_tokens(&undesired_content) {
            self.insert_caption_link(&image_id, &token, "undesired", None, false)?;
            if legacy_backcompat {
                self.insert_caption_link(&image_id, &token, "undesired", None, true)?;
            }
        }

        for (idx, row) in char_payload.iter().enumerate() {
            if let Some(undesired) = row.undesired_content.as_ref() {
                for token in split_caption_tokens(undesired) {
                    self.insert_caption_link(
                        &image_id,
                        &token,
                        "chara_undesired",
                        Some(idx as i64),
                        false,
                    )?;
                    if legacy_backcompat {
                        self.insert_caption_link(
                            &image_id,
                            &token,
                            "chara_undesired",
                            Some(idx as i64),
                            true,
                        )?;
                    }
                }
            }
        }

        tx.commit()?;
        Ok(image_id)
    }

    pub fn load_image_metadata_json(&self, image_id: &str) -> Result<Option<String>, StoreError> {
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

    pub fn update_thumbnail(
        &self,
        image_id: &str,
        thumbnail_bytes: &[u8],
    ) -> Result<bool, StoreError> {
        let encrypted_thumbnail = self.encrypt_bytes(thumbnail_bytes)?;
        let updated = self.conn.execute(
            "UPDATE images SET thumbnail = ?1 WHERE id = ?2",
            params![encrypted_thumbnail, image_id],
        )?;
        Ok(updated > 0)
    }

    pub fn add_category(&self, title: &str) -> Result<String, StoreError> {
        let category_id = Uuid::new_v4().to_string();
        let created_at = unix_timestamp_now();
        let encrypted_title = self.encrypt_string(title)?;
        self.conn.execute(
            "INSERT INTO categories (id, title, created_at) VALUES (?1, ?2, ?3)",
            params![category_id, encrypted_title, created_at],
        )?;
        Ok(category_id)
    }

    pub fn delete_image(&self, image_id: &str) -> Result<bool, StoreError> {
        self.conn.execute(
            "DELETE FROM category_images WHERE image_id = ?1",
            params![image_id],
        )?;
        self.conn.execute(
            "DELETE FROM v2_image_captions WHERE image_id = ?1",
            params![image_id],
        )?;
        self.conn.execute(
            "DELETE FROM image_captions WHERE image_id = ?1",
            params![image_id],
        )?;
        let deleted_images = self
            .conn
            .execute("DELETE FROM images WHERE id = ?1", params![image_id])?;
        if deleted_images == 0 {
            return Ok(false);
        }

        self.conn.execute(
            "DELETE FROM v2_captions
             WHERE id NOT IN (SELECT DISTINCT caption_id FROM v2_image_captions)",
            [],
        )?;
        self.conn.execute(
            "DELETE FROM captions
             WHERE id NOT IN (SELECT DISTINCT caption_id FROM image_captions)",
            [],
        )?;
        Ok(true)
    }

    pub fn assign_image_to_category(
        &self,
        image_id: &str,
        category_id: &str,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT OR IGNORE INTO category_images (image_id, category_id)
             VALUES (?1, ?2)",
            params![image_id, category_id],
        )?;
        Ok(())
    }

    pub fn delete_category(&self, category_id: &str) -> Result<bool, StoreError> {
        // Remove only category links + the category itself. Images must remain intact.
        self.conn.execute(
            "DELETE FROM category_images WHERE category_id = ?1",
            params![category_id],
        )?;
        let deleted_categories = self
            .conn
            .execute("DELETE FROM categories WHERE id = ?1", params![category_id])?;
        Ok(deleted_categories > 0)
    }

    fn count_images(&self) -> Result<i64, StoreError> {
        let count = self
            .conn
            .query_row("SELECT COUNT(*) FROM images", [], |row| row.get(0))?;
        Ok(count)
    }

    fn count_pending_v2_metadata(&self) -> Result<i64, StoreError> {
        let count = self.conn.query_row(
            "SELECT COUNT(*)
             FROM images
             WHERE id NOT IN (SELECT image_id FROM v2_image_metadata)",
            [],
            |row| row.get(0),
        )?;
        Ok(count)
    }

    pub fn load_thumbnails(
        &self,
        limit: usize,
        offset: usize,
    ) -> Result<ThumbnailPage, StoreError> {
        let limit = limit.clamp(1, MAX_THUMBNAIL_PAGE_SIZE);
        let total_i64: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM images", [], |row| row.get(0))?;
        let total = total_i64.max(0) as usize;

        let mut stmt = self.conn.prepare(
            "SELECT id, thumbnail, created_at
             FROM images
             ORDER BY created_at DESC, id DESC
             LIMIT ?1 OFFSET ?2",
        )?;
        let rows = stmt.query_map(params![limit as i64, offset as i64], |row| {
            let id: String = row.get(0)?;
            let thumbnail_encrypted: Vec<u8> = row.get(1)?;
            let created_at: i64 = row.get(2)?;
            Ok((id, thumbnail_encrypted, created_at))
        })?;

        let mut rows_out = Vec::new();
        for row in rows {
            rows_out.push(row?);
        }

        self.build_thumbnail_page(rows_out, total, offset)
    }

    pub fn load_thumbnails_by_category_id(
        &self,
        category_id: &str,
        limit: usize,
        offset: usize,
    ) -> Result<ThumbnailPage, StoreError> {
        let limit = limit.clamp(1, MAX_THUMBNAIL_PAGE_SIZE);
        let total_i64: i64 = self.conn.query_row(
            "SELECT COUNT(*)
             FROM category_images
             WHERE category_id = ?1",
            params![category_id],
            |row| row.get(0),
        )?;
        let total = total_i64.max(0) as usize;

        let mut stmt = self.conn.prepare(
            "SELECT i.id, i.thumbnail, i.created_at
             FROM images i
             INNER JOIN category_images ci ON ci.image_id = i.id
             WHERE ci.category_id = ?1
             ORDER BY i.created_at DESC, i.id DESC
             LIMIT ?2 OFFSET ?3",
        )?;
        let rows = stmt.query_map(params![category_id, limit as i64, offset as i64], |row| {
            let id: String = row.get(0)?;
            let thumbnail_encrypted: Vec<u8> = row.get(1)?;
            let created_at: i64 = row.get(2)?;
            Ok((id, thumbnail_encrypted, created_at))
        })?;

        let mut rows_out = Vec::new();
        for row in rows {
            rows_out.push(row?);
        }

        self.build_thumbnail_page(rows_out, total, offset)
    }

    pub fn load_thumbnail_summary(
        &self,
        limit: usize,
        offset: usize,
        category_id: Option<&str>,
    ) -> Result<ThumbnailSummaryPage, StoreError> {
        let limit = limit.clamp(1, MAX_THUMBNAIL_PAGE_SIZE);
        match category_id {
            Some(category_id) => {
                self.load_thumbnail_summary_by_category_id(category_id, limit, offset)
            }
            None => self.load_all_thumbnail_summary(limit, offset),
        }
    }

    fn load_all_thumbnail_summary(
        &self,
        limit: usize,
        offset: usize,
    ) -> Result<ThumbnailSummaryPage, StoreError> {
        let total_i64: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM images", [], |row| row.get(0))?;
        let total = total_i64.max(0) as usize;

        let mut stmt = self.conn.prepare(
            "SELECT id, created_at
             FROM images
             ORDER BY created_at DESC, id DESC
             LIMIT ?1 OFFSET ?2",
        )?;
        let rows = stmt.query_map(params![limit as i64, offset as i64], |row| {
            let id: String = row.get(0)?;
            let created_at: i64 = row.get(1)?;
            Ok((id, created_at))
        })?;

        let mut rows_out = Vec::new();
        for row in rows {
            rows_out.push(row?);
        }

        self.build_thumbnail_summary_page(rows_out, total, offset)
    }

    fn load_thumbnail_summary_by_category_id(
        &self,
        category_id: &str,
        limit: usize,
        offset: usize,
    ) -> Result<ThumbnailSummaryPage, StoreError> {
        let total_i64: i64 = self.conn.query_row(
            "SELECT COUNT(*)
             FROM category_images
             WHERE category_id = ?1",
            params![category_id],
            |row| row.get(0),
        )?;
        let total = total_i64.max(0) as usize;

        let mut stmt = self.conn.prepare(
            "SELECT i.id, i.created_at
             FROM images i
             INNER JOIN category_images ci ON ci.image_id = i.id
             WHERE ci.category_id = ?1
             ORDER BY i.created_at DESC, i.id DESC
             LIMIT ?2 OFFSET ?3",
        )?;
        let rows = stmt.query_map(params![category_id, limit as i64, offset as i64], |row| {
            let id: String = row.get(0)?;
            let created_at: i64 = row.get(1)?;
            Ok((id, created_at))
        })?;

        let mut rows_out = Vec::new();
        for row in rows {
            rows_out.push(row?);
        }

        self.build_thumbnail_summary_page(rows_out, total, offset)
    }

    pub fn find_image_ids_by_caption(
        &self,
        caption_type: &str,
        normalized_text: &str,
    ) -> Result<Vec<String>, StoreError> {
        let lookup = self.caption_lookup_hash(normalized_text);
        let (captions_table, image_captions_table) = self.caption_read_tables()?;
        let sql = format!(
            "SELECT DISTINCT ic.image_id
             FROM {image_captions_table} ic
             INNER JOIN {captions_table} c ON c.id = ic.caption_id
             WHERE c.lookup_hash = ?1 AND c.type = ?2"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(params![lookup, caption_type])?;
        let mut ids = Vec::new();
        while let Some(row) = rows.next()? {
            ids.push(row.get(0)?);
        }
        Ok(ids)
    }

    pub fn load_image_captions(&self, image_id: &str) -> Result<Vec<CaptionRecord>, StoreError> {
        let mut map = self.load_captions_for_images(std::slice::from_ref(&image_id.to_string()))?;
        Ok(map.remove(image_id).unwrap_or_default())
    }

    pub fn load_thumbnails_by_ids(
        &self,
        image_ids: &[String],
        limit: usize,
        offset: usize,
    ) -> Result<ThumbnailPage, StoreError> {
        let limit = limit.clamp(1, MAX_THUMBNAIL_PAGE_SIZE);
        let total = image_ids.len();
        let page_ids = image_ids
            .iter()
            .skip(offset)
            .take(limit)
            .cloned()
            .collect::<Vec<_>>();

        if page_ids.is_empty() {
            return self.build_thumbnail_page(Vec::new(), total, offset);
        }

        let placeholders = std::iter::repeat("?")
            .take(page_ids.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT id, thumbnail, created_at
             FROM images
             WHERE id IN ({placeholders})"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(
            params_from_iter(page_ids.iter().map(|id| id.as_str())),
            |row| {
                let id: String = row.get(0)?;
                let thumbnail_encrypted: Vec<u8> = row.get(1)?;
                let created_at: i64 = row.get(2)?;
                Ok((id, thumbnail_encrypted, created_at))
            },
        )?;

        let mut rows_by_id = HashMap::new();
        for row in rows {
            let (id, thumbnail, created_at) = row?;
            rows_by_id.insert(id.clone(), (id, thumbnail, created_at));
        }

        let rows_out = page_ids
            .into_iter()
            .filter_map(|id| rows_by_id.remove(&id))
            .collect::<Vec<_>>();

        self.build_thumbnail_page(rows_out, total, offset)
    }

    pub fn load_categories(&self) -> Result<Vec<CategoryRecord>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT cat.id, cat.title, cat.created_at, COUNT(ci.image_id)
             FROM categories cat
             LEFT JOIN category_images ci ON ci.category_id = cat.id
             GROUP BY cat.id, cat.title, cat.created_at
             ORDER BY cat.created_at DESC, cat.rowid DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            let id: String = row.get(0)?;
            let encrypted_title: Vec<u8> = row.get(1)?;
            let created_at: i64 = row.get(2)?;
            let image_count: i64 = row.get(3)?;
            Ok((id, encrypted_title, created_at, image_count))
        })?;

        let mut out = Vec::new();
        for row in rows {
            let (id, encrypted_title, created_at, image_count) = row?;
            out.push(CategoryRecord {
                id,
                title: self.decrypt_string(&encrypted_title)?,
                created_at,
                image_count: Some(image_count.max(0) as u32),
            });
        }
        Ok(out)
    }

    pub fn load_captions(&self) -> Result<Vec<CaptionRecord>, StoreError> {
        let (captions_table, image_captions_table) = self.caption_read_tables()?;
        let mut stmt = self.conn.prepare(&format!(
            "SELECT DISTINCT ic.image_id, c.id, c.text, c.type, c.created_at
                 FROM {captions_table} c
                 INNER JOIN {image_captions_table} ic ON ic.caption_id = c.id
                 ORDER BY c.type ASC, c.created_at DESC, c.rowid DESC"
        ))?;
        let rows = stmt.query_map([], |row| {
            let image_id: String = row.get(0)?;
            let id: String = row.get(1)?;
            let encrypted_text: Vec<u8> = row.get(2)?;
            let caption_type: String = row.get(3)?;
            let created_at: i64 = row.get(4)?;
            Ok((image_id, id, encrypted_text, caption_type, created_at))
        })?;

        let mut out = Vec::new();
        for row in rows {
            let (image_id, id, encrypted_text, caption_type, created_at) = row?;
            out.push(CaptionRecord {
                id,
                image_id,
                text: self.decrypt_string(&encrypted_text)?,
                caption_type,
                created_at,
            });
        }
        Ok(out)
    }

    pub fn load_tag_summaries(&self) -> Result<Vec<TagSummaryRecord>, StoreError> {
        let (captions_table, image_captions_table) = self.caption_read_tables()?;
        let mut stmt = self.conn.prepare(&format!(
            "SELECT c.text, c.type, COUNT(DISTINCT ic.image_id), GROUP_CONCAT(DISTINCT ic.image_id)
             FROM {captions_table} c
             INNER JOIN {image_captions_table} ic ON ic.caption_id = c.id
             GROUP BY c.id, c.text, c.type
             ORDER BY c.type ASC, c.created_at DESC, c.rowid DESC"
        ))?;
        let rows = stmt.query_map([], |row| {
            let encrypted_text: Vec<u8> = row.get(0)?;
            let caption_type: String = row.get(1)?;
            let image_count: i64 = row.get(2)?;
            let image_ids: Option<String> = row.get(3)?;
            Ok((encrypted_text, caption_type, image_count, image_ids))
        })?;

        let mut out = Vec::new();
        for row in rows {
            let (encrypted_text, caption_type, image_count, image_ids) = row?;
            let image_ids = image_ids
                .unwrap_or_default()
                .split(',')
                .filter(|id| !id.is_empty())
                .map(ToOwned::to_owned)
                .collect();
            out.push(TagSummaryRecord {
                text: self.decrypt_string(&encrypted_text)?,
                caption_type,
                image_count: image_count.max(0) as u32,
                image_ids,
            });
        }
        Ok(out)
    }

    pub fn load_full_image_bytes(
        &self,
        image_id: &str,
    ) -> Result<(String, Vec<u8>, i64), StoreError> {
        let (image_type, encrypted_image, created_at): (String, Vec<u8>, i64) =
            self.conn.query_row(
                "SELECT type, image, created_at FROM images WHERE id = ?1",
                params![image_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
        let image_data = self.decrypt_bytes(&encrypted_image)?;
        Ok((image_type, image_data, created_at))
    }

    fn build_thumbnail_page(
        &self,
        rows: Vec<(String, Vec<u8>, i64)>,
        total: usize,
        offset: usize,
    ) -> Result<ThumbnailPage, StoreError> {
        let image_ids = rows.iter().map(|(id, _, _)| id.clone()).collect::<Vec<_>>();
        let mut captions_by_image = self.load_captions_for_images(&image_ids)?;
        let mut categories_by_image = self.load_categories_for_images(&image_ids)?;

        let mut items = Vec::with_capacity(rows.len());
        for (id, thumbnail_encrypted, created_at) in rows {
            let thumbnail = self.decrypt_bytes(&thumbnail_encrypted)?;
            let captions = captions_by_image.remove(&id).unwrap_or_default();
            let categories = categories_by_image.remove(&id).unwrap_or_default();
            items.push(ThumbnailRecord {
                id,
                thumbnail,
                created_at,
                captions,
                categories,
            });
        }

        let next_offset = if offset + items.len() < total {
            Some(offset + items.len())
        } else {
            None
        };

        Ok(ThumbnailPage {
            items,
            total,
            next_offset,
        })
    }

    fn build_thumbnail_summary_page(
        &self,
        rows: Vec<(String, i64)>,
        total: usize,
        offset: usize,
    ) -> Result<ThumbnailSummaryPage, StoreError> {
        let image_ids = rows.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
        let mut captions_by_image = self.load_captions_for_images(&image_ids)?;
        let mut categories_by_image = self.load_categories_for_images(&image_ids)?;

        let mut items = Vec::with_capacity(rows.len());
        for (id, created_at) in rows {
            let captions = captions_by_image.remove(&id).unwrap_or_default();
            let categories = categories_by_image.remove(&id).unwrap_or_default();
            let primary_caption = captions
                .iter()
                .find(|caption| caption.caption_type == "generic")
                .or_else(|| captions.first())
                .map(|caption| caption.text.clone());
            let mut search_text = String::new();
            for caption in &captions {
                if !search_text.is_empty() {
                    search_text.push('\n');
                }
                for ch in caption.text.chars().flat_map(char::to_lowercase) {
                    search_text.push(ch);
                }
            }
            for category in &categories {
                if !search_text.is_empty() {
                    search_text.push('\n');
                }
                for ch in category.title.chars().flat_map(char::to_lowercase) {
                    search_text.push(ch);
                }
            }
            items.push(ThumbnailSummaryRecord {
                id,
                created_at,
                primary_caption,
                search_text,
                categories,
            });
        }

        let next_offset = if offset + items.len() < total {
            Some(offset + items.len())
        } else {
            None
        };

        Ok(ThumbnailSummaryPage {
            items,
            total,
            next_offset,
        })
    }

    fn load_captions_for_images(
        &self,
        image_ids: &[String],
    ) -> Result<HashMap<String, Vec<CaptionRecord>>, StoreError> {
        let mut grouped: HashMap<String, Vec<CaptionRecord>> = HashMap::new();
        if image_ids.is_empty() {
            return Ok(grouped);
        }
        let (captions_table, image_captions_table) = self.caption_read_tables()?;

        let mut text_cache: HashMap<String, String> = HashMap::new();
        for chunk in image_ids.chunks(IN_QUERY_CHUNK_SIZE) {
            let placeholders = std::iter::repeat("?")
                .take(chunk.len())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "SELECT DISTINCT ic.image_id, c.id, c.text, c.type, c.created_at
                 FROM {image_captions_table} ic
                 INNER JOIN {captions_table} c ON c.id = ic.caption_id
                 WHERE ic.image_id IN ({placeholders})
                 ORDER BY ic.image_id ASC, c.type ASC, c.created_at DESC, c.rowid DESC"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let mut rows = stmt.query(params_from_iter(chunk.iter().map(|id| id.as_str())))?;
            while let Some(row) = rows.next()? {
                let image_id: String = row.get(0)?;
                let caption_id: String = row.get(1)?;
                let encrypted_text: Vec<u8> = row.get(2)?;
                let caption_type: String = row.get(3)?;
                let created_at: i64 = row.get(4)?;
                let text = match text_cache.get(&caption_id) {
                    Some(existing) => existing.clone(),
                    None => {
                        let decrypted = self.decrypt_string(&encrypted_text)?;
                        text_cache.insert(caption_id.clone(), decrypted.clone());
                        decrypted
                    }
                };
                grouped.entry(image_id).or_default().push(CaptionRecord {
                    id: caption_id,
                    image_id: String::new(),
                    text,
                    caption_type,
                    created_at,
                });
            }
        }

        Ok(grouped)
    }

    fn caption_read_tables(&self) -> Result<(&'static str, &'static str), StoreError> {
        if self.schema_version()? < CURRENT_SCHEMA_VERSION {
            Ok(("captions", "image_captions"))
        } else {
            Ok(("v2_captions", "v2_image_captions"))
        }
    }

    fn load_categories_for_images(
        &self,
        image_ids: &[String],
    ) -> Result<HashMap<String, Vec<CategoryRecord>>, StoreError> {
        let mut grouped: HashMap<String, Vec<CategoryRecord>> = HashMap::new();
        if image_ids.is_empty() {
            return Ok(grouped);
        }

        let mut title_cache: HashMap<String, String> = HashMap::new();
        for chunk in image_ids.chunks(IN_QUERY_CHUNK_SIZE) {
            let placeholders = std::iter::repeat("?")
                .take(chunk.len())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "SELECT ci.image_id, cat.id, cat.title, cat.created_at
                 FROM category_images ci
                 INNER JOIN categories cat ON cat.id = ci.category_id
                 WHERE ci.image_id IN ({placeholders})
                 ORDER BY ci.image_id ASC, cat.created_at DESC, cat.rowid DESC"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let mut rows = stmt.query(params_from_iter(chunk.iter().map(|id| id.as_str())))?;
            while let Some(row) = rows.next()? {
                let image_id: String = row.get(0)?;
                let category_id: String = row.get(1)?;
                let encrypted_title: Vec<u8> = row.get(2)?;
                let created_at: i64 = row.get(3)?;
                let title = match title_cache.get(&category_id) {
                    Some(existing) => existing.clone(),
                    None => {
                        let decrypted = self.decrypt_string(&encrypted_title)?;
                        title_cache.insert(category_id.clone(), decrypted.clone());
                        decrypted
                    }
                };
                grouped.entry(image_id).or_default().push(CategoryRecord {
                    id: category_id,
                    title,
                    created_at,
                    image_count: None,
                });
            }
        }

        Ok(grouped)
    }

    fn insert_caption_link(
        &self,
        image_id: &str,
        text: &str,
        caption_type: &str,
        chara_idx: Option<i64>,
        legacy: bool,
    ) -> Result<(), StoreError> {
        let caption_id = self.find_or_create_caption(text, caption_type, legacy)?;
        let table = if legacy {
            "image_captions"
        } else {
            "v2_image_captions"
        };
        let sql = format!(
            "INSERT OR IGNORE INTO {table} (image_id, caption_id, chara_idx)
             VALUES (?1, ?2, ?3)"
        );
        self.conn
            .execute(&sql, params![image_id, caption_id, chara_idx])?;
        Ok(())
    }

    fn index_v2_caption_tokens(
        &self,
        image_id: &str,
        caption: &str,
        caption_type: &str,
        chara_idx: Option<i64>,
    ) -> Result<(), StoreError> {
        for token in split_caption_tokens(caption) {
            self.insert_caption_link(image_id, &token, caption_type, chara_idx, false)?;
        }
        Ok(())
    }

    fn discard_legacy_v1_metadata(&self) -> Result<(), StoreError> {
        let encrypted_base = self.encrypt_string("")?;
        let encrypted_chara = self.encrypt_string("[]")?;
        self.conn.execute(
            "UPDATE images SET base_caption = ?1, charas_caption = ?2",
            params![encrypted_base, encrypted_chara],
        )?;
        self.conn.execute("DELETE FROM image_captions", [])?;
        self.conn.execute("DELETE FROM captions", [])?;
        self.conn.execute_batch("VACUUM")?;
        Ok(())
    }

    fn find_or_create_caption(
        &self,
        text: &str,
        caption_type: &str,
        legacy: bool,
    ) -> Result<String, StoreError> {
        let lookup = self.caption_lookup_hash(text);
        let id = Uuid::new_v4().to_string();
        let encrypted = self.encrypt_string(text)?;
        let created_at = unix_timestamp_now();
        let table = if legacy { "captions" } else { "v2_captions" };
        let sql = format!(
            "INSERT INTO {table} (id, text, type, parent_id, lookup_hash, created_at)
             VALUES (?1, ?2, ?3, NULL, ?4, ?5)
             ON CONFLICT(lookup_hash) DO UPDATE SET
                text = excluded.text,
                type = excluded.type"
        );
        self.conn.execute(
            &sql,
            params![id, encrypted, caption_type, lookup, created_at],
        )?;

        let select_sql = format!("SELECT id FROM {table} WHERE lookup_hash = ?1");
        let resolved_id: String = self
            .conn
            .query_row(&select_sql, params![lookup], |row| row.get(0))?;
        Ok(resolved_id)
    }

    fn caption_lookup_hash(&self, normalized: &str) -> Vec<u8> {
        let mut hasher = Sha256::new();
        hasher.update(self.vault_key);
        hasher.update(normalized.as_bytes());
        hasher.finalize().to_vec()
    }

    fn encrypt_string(&self, value: &str) -> Result<Vec<u8>, StoreError> {
        self.encrypt_bytes(value.as_bytes())
    }

    fn decrypt_string(&self, value: &[u8]) -> Result<String, StoreError> {
        let bytes = self.decrypt_bytes(value)?;
        String::from_utf8(bytes).map_err(|_| StoreError::InvalidMetadata("utf8 decode"))
    }

    fn encrypt_bytes(&self, plain: &[u8]) -> Result<Vec<u8>, StoreError> {
        encrypt_with_key(&self.vault_key, plain)
    }

    fn decrypt_bytes(&self, cipher: &[u8]) -> Result<Vec<u8>, StoreError> {
        decrypt_with_key(&self.vault_key, cipher)
    }

    fn store_metadata_json(&self, image_id: &str, metadata_json: &str) -> Result<(), StoreError> {
        let compressed = zstd::encode_all(metadata_json.as_bytes(), METADATA_COMPRESSION_LEVEL)
            .map_err(|_| StoreError::InvalidMetadata("metadata compress"))?;
        let encrypted = self.encrypt_bytes(&compressed)?;
        self.conn.execute(
            "INSERT INTO v2_image_metadata (image_id, metadata_json)
             VALUES (?1, ?2)
             ON CONFLICT(image_id) DO UPDATE SET
                metadata_json = excluded.metadata_json",
            params![image_id, encrypted],
        )?;
        Ok(())
    }
}

fn unix_timestamp_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn legacy_metadata_json(base_caption: &str, charas_caption: &str) -> Result<String, StoreError> {
    let charas = serde_json::from_str::<Vec<crate::metadata::CharaCaptionPayload>>(charas_caption)
        .unwrap_or_default()
        .into_iter()
        .map(|row| {
            serde_json::json!({
                "char_caption": row.captions,
                "centers": row.centers.unwrap_or_else(|| serde_json::json!([{ "x": 0.5, "y": 0.5 }]))
            })
        })
        .collect::<Vec<_>>();

    Ok(serde_json::to_string(&serde_json::json!({
        "prompt": base_caption,
        "v4_prompt": {
            "caption": {
                "base_caption": base_caption,
                "char_captions": charas
            },
            "use_coords": false,
            "use_order": true,
            "legacy_uc": false
        },
        "v4_negative_prompt": {
            "caption": {
                "base_caption": "",
                "char_captions": []
            },
            "use_coords": false,
            "use_order": false,
            "legacy_uc": false
        },
        "naivault_backfill": {
            "source_schema_version": 1,
            "lossy": true
        }
    }))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_metadata() -> String {
        serde_json::json!({
            "prompt": "unused fallback",
            "prompt_structure": {
                "caption": {
                    "base_caption": "A Cat,  Blue Sky,   soft light",
                    "char_captions": [
                        { "char_caption": "cat ears, white dress" },
                        { "char_caption": "sword, blue sky" }
                    ]
                }
            }
        })
        .to_string()
    }

    fn sample_v2_metadata() -> String {
        serde_json::json!({
            "prompt": "2boys, park, ice cream cart",
            "uc": "blurry, lowres",
            "steps": 23,
            "height": 1216,
            "width": 832,
            "scale": 5,
            "seed": 1799647653_u64,
            "sampler": "k_euler_ancestral",
            "v4_prompt": {
                "caption": {
                    "base_caption": "2boys, park, ice cream cart",
                    "char_captions": [
                        { "char_caption": "kagamine len, mutual#hand holding", "centers": [{ "x": 0.5, "y": 0.5 }] },
                        { "char_caption": "kaito (vocaloid), holding ice cream, mutual#hand holding", "centers": [{ "x": 0.7, "y": 0.5 }] }
                    ]
                },
                "use_coords": false,
                "use_order": true,
                "legacy_uc": false
            },
            "v4_negative_prompt": {
                "caption": {
                    "base_caption": "blurry, lowres",
                    "char_captions": [
                        { "char_caption": "bad hands", "centers": [{ "x": 0.5, "y": 0.5 }] },
                        { "char_caption": "melted ice cream", "centers": [{ "x": 0.7, "y": 0.5 }] }
                    ]
                },
                "use_coords": false,
                "use_order": false,
                "legacy_uc": false
            }
        })
        .to_string()
    }

    #[test]
    fn creates_open_vault_and_indexes_v2_captions_without_legacy_backcompat() {
        let conn = Connection::open_in_memory().expect("in-memory db");
        let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");
        assert_eq!(store.backcompat_target().expect("backcompat target"), None);

        let image_id = store
            .insert_image(ImageInput {
                id: Some("img-1"),
                metadata_comment_json: &sample_metadata(),
                image_type: "png",
                image_bytes: b"image",
                thumbnail_bytes: b"thumb",
                created_at: None,
            })
            .expect("insert image");
        assert_eq!(image_id, "img-1");

        let captions_count: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM v2_captions", [], |row| row.get(0))
            .expect("count captions");
        assert_eq!(captions_count, 6);

        let links_count: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM v2_image_captions", [], |row| {
                row.get(0)
            })
            .expect("count links");
        assert_eq!(links_count, 7);

        let legacy_captions_count: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM captions", [], |row| row.get(0))
            .expect("count legacy captions");
        assert_eq!(legacy_captions_count, 0);
    }

    #[test]
    fn stores_v2_metadata_compactly_and_loads_only_on_request() {
        let conn = Connection::open_in_memory().expect("in-memory db");
        let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");
        let metadata = sample_v2_metadata();

        store
            .insert_image(ImageInput {
                id: Some("v2-img"),
                metadata_comment_json: &metadata,
                image_type: "image/png",
                image_bytes: b"image",
                thumbnail_bytes: b"thumb",
                created_at: Some(100),
            })
            .expect("insert v2 image");

        assert_eq!(store.schema_version().expect("schema version"), 2);
        let metadata_len: i64 = store
            .conn
            .query_row(
                "SELECT length(metadata_json) FROM v2_image_metadata WHERE image_id = 'v2-img'",
                [],
                |row| row.get(0),
            )
            .expect("metadata length");
        assert!(
            metadata_len < metadata.len() as i64,
            "compressed encrypted metadata should stay smaller than raw JSON"
        );

        let loaded = store
            .load_image_metadata_json("v2-img")
            .expect("load metadata")
            .expect("metadata row");
        assert_eq!(loaded, metadata);

        let captions = store.load_captions().expect("captions");
        assert!(
            captions
                .iter()
                .any(|caption| caption.caption_type == "undesired")
        );
        assert!(
            captions
                .iter()
                .any(|caption| caption.caption_type == "chara_undesired")
        );
    }

    #[test]
    fn migrates_v1_vaults_with_lossy_backfilled_metadata() {
        let conn = Connection::open_in_memory().expect("in-memory db");
        let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");
        crate::schema::write_backcompat_target(&store.conn, Some(1))
            .expect("enable v1-compatible legacy writes");
        store
            .insert_image(ImageInput {
                id: Some("legacy-img"),
                metadata_comment_json: &sample_metadata(),
                image_type: "image/png",
                image_bytes: b"image",
                thumbnail_bytes: b"thumb",
                created_at: Some(100),
            })
            .expect("insert image");
        store
            .conn
            .execute("DELETE FROM v2_image_metadata", [])
            .expect("clear metadata");
        store
            .conn
            .execute("DELETE FROM v2_image_captions", [])
            .expect("clear v2 caption links");
        store
            .conn
            .execute("DELETE FROM v2_captions", [])
            .expect("clear v2 captions");
        store
            .conn
            .execute(
                "DELETE FROM vault_metadata WHERE key = 'schema_version'",
                [],
            )
            .expect("clear schema version");
        store
            .conn
            .execute(
                "DELETE FROM vault_metadata WHERE key = 'backcompat_target'",
                [],
            )
            .expect("clear backcompat target");

        assert_eq!(store.schema_version().expect("schema version"), 1);
        assert_eq!(store.load_captions().expect("legacy captions").len(), 6);
        assert!(store.needs_schema_migration().expect("needs migration"));
        assert_eq!(store.migrate_to_v2(Some(1)).expect("migrate"), 2);
        assert_eq!(
            store.backcompat_target().expect("backcompat target"),
            Some(1)
        );
        assert!(!store.needs_schema_migration().expect("needs migration"));
        assert_eq!(store.load_captions().expect("v2 captions").len(), 6);

        let loaded = store
            .load_image_metadata_json("legacy-img")
            .expect("load metadata")
            .expect("metadata row");
        let parsed: serde_json::Value = serde_json::from_str(&loaded).expect("json");
        assert_eq!(parsed["prompt"], "A Cat,  Blue Sky,   soft light");
        assert_eq!(parsed["naivault_backfill"]["source_schema_version"], 1);
        assert_eq!(parsed["naivault_backfill"]["lossy"], true);
    }

    #[test]
    fn no_backcompat_migration_discards_legacy_v1_metadata() {
        let conn = Connection::open_in_memory().expect("in-memory db");
        let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");
        crate::schema::write_backcompat_target(&store.conn, Some(1))
            .expect("enable v1-compatible legacy writes");
        store
            .insert_image(ImageInput {
                id: Some("legacy-img"),
                metadata_comment_json: &sample_metadata(),
                image_type: "image/png",
                image_bytes: b"image",
                thumbnail_bytes: b"thumb",
                created_at: Some(100),
            })
            .expect("insert image");
        store
            .conn
            .execute("DELETE FROM v2_image_metadata", [])
            .expect("clear metadata");
        store
            .conn
            .execute("DELETE FROM v2_image_captions", [])
            .expect("clear v2 caption links");
        store
            .conn
            .execute("DELETE FROM v2_captions", [])
            .expect("clear v2 captions");
        store
            .conn
            .execute(
                "DELETE FROM vault_metadata WHERE key = 'schema_version'",
                [],
            )
            .expect("clear schema version");

        assert_eq!(store.migrate_to_v2(None).expect("migrate"), 2);
        assert_eq!(store.backcompat_target().expect("backcompat target"), None);
        assert_eq!(store.load_captions().expect("v2 captions").len(), 6);
        assert!(
            store
                .load_image_metadata_json("legacy-img")
                .expect("metadata")
                .is_some()
        );

        let legacy_base: String = store
            .conn
            .query_row(
                "SELECT base_caption FROM images WHERE id = 'legacy-img'",
                [],
                |row| {
                    let encrypted: Vec<u8> = row.get(0)?;
                    Ok(store
                        .decrypt_string(&encrypted)
                        .expect("decrypt base caption"))
                },
            )
            .expect("legacy base caption");
        let legacy_charas: String = store
            .conn
            .query_row(
                "SELECT charas_caption FROM images WHERE id = 'legacy-img'",
                [],
                |row| {
                    let encrypted: Vec<u8> = row.get(0)?;
                    Ok(store
                        .decrypt_string(&encrypted)
                        .expect("decrypt charas caption"))
                },
            )
            .expect("legacy charas caption");
        let legacy_caption_count: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM captions", [], |row| row.get(0))
            .expect("legacy captions count");
        let legacy_link_count: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM image_captions", [], |row| row.get(0))
            .expect("legacy links count");

        assert_eq!(legacy_base, "");
        assert_eq!(legacy_charas, "[]");
        assert_eq!(legacy_caption_count, 0);
        assert_eq!(legacy_link_count, 0);
    }

    #[test]
    fn v1_vaults_can_insert_images_without_upgrading() {
        let conn = Connection::open_in_memory().expect("in-memory db");
        let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");
        store
            .conn
            .execute(
                "DELETE FROM vault_metadata WHERE key = 'schema_version'",
                [],
            )
            .expect("clear schema version");
        store
            .conn
            .execute(
                "DELETE FROM vault_metadata WHERE key = 'backcompat_target'",
                [],
            )
            .expect("clear backcompat target");

        assert_eq!(store.schema_version().expect("schema version"), 1);
        store
            .insert_image(ImageInput {
                id: Some("v1-new-img"),
                metadata_comment_json: &sample_v2_metadata(),
                image_type: "image/png",
                image_bytes: b"image",
                thumbnail_bytes: b"thumb",
                created_at: Some(200),
            })
            .expect("insert image into v1 vault");
        assert_eq!(store.schema_version().expect("schema version"), 1);

        let current_reader_captions = store.load_captions().expect("current reader captions");
        assert!(
            current_reader_captions
                .iter()
                .any(|caption| caption.text == "2boys")
        );

        let legacy_base: String = store
            .conn
            .query_row(
                "SELECT base_caption FROM images WHERE id = 'v1-new-img'",
                [],
                |row| {
                    let encrypted: Vec<u8> = row.get(0)?;
                    Ok(store
                        .decrypt_string(&encrypted)
                        .expect("decrypt base caption"))
                },
            )
            .expect("legacy base caption");
        assert_eq!(legacy_base, "2boys, park, ice cream cart");

        let legacy_captions_count: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*)
                 FROM image_captions ic
                 INNER JOIN captions c ON c.id = ic.caption_id
                 WHERE ic.image_id = 'v1-new-img'",
                [],
                |row| row.get(0),
            )
            .expect("legacy caption count");
        assert!(legacy_captions_count > 0);
    }

    #[test]
    fn wraps_and_unlocks_master_password_vault_key() {
        let conn = Connection::open_in_memory().expect("in-memory db");
        let store = VaultStore::create(
            conn,
            LockMode::MasterPassword,
            Some("correct horse battery staple"),
        )
        .expect("password vault create");

        let image_id = store
            .insert_image(ImageInput {
                id: None,
                metadata_comment_json: &sample_metadata(),
                image_type: "png",
                image_bytes: b"secure-image",
                thumbnail_bytes: b"secure-thumb",
                created_at: None,
            })
            .expect("insert image");

        let conn = store.conn;
        let reopened =
            VaultStore::unlock(conn, Some("correct horse battery staple")).expect("unlock");
        let image_count: i64 = reopened
            .conn
            .query_row(
                "SELECT COUNT(*) FROM images WHERE id = ?1",
                params![image_id],
                |row| row.get(0),
            )
            .expect("count image");
        assert_eq!(image_count, 1);
    }

    #[test]
    fn deleting_category_only_removes_links_not_images() {
        let conn = Connection::open_in_memory().expect("in-memory db");
        let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");

        let image_id = store
            .insert_image(ImageInput {
                id: Some("img-keep"),
                metadata_comment_json: &sample_metadata(),
                image_type: "png",
                image_bytes: b"image",
                thumbnail_bytes: b"thumb",
                created_at: None,
            })
            .expect("insert image");
        let category_id = store.add_category("to-delete").expect("add category");
        store
            .assign_image_to_category(&image_id, &category_id)
            .expect("assign image to category");

        let deleted = store
            .delete_category(&category_id)
            .expect("delete category should succeed");
        assert!(deleted);

        let image_count: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM images WHERE id = ?1",
                params![image_id],
                |row| row.get(0),
            )
            .expect("count image");
        assert_eq!(image_count, 1);

        let category_count: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM categories WHERE id = ?1",
                params![category_id],
                |row| row.get(0),
            )
            .expect("count category");
        assert_eq!(category_count, 0);

        let link_count: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM category_images", [], |row| row.get(0))
            .expect("count links");
        assert_eq!(link_count, 0);
    }

    #[test]
    fn loads_thumbnails_filtered_by_category_id() {
        let conn = Connection::open_in_memory().expect("in-memory db");
        let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");

        let image_a = store
            .insert_image(ImageInput {
                id: Some("img-a"),
                metadata_comment_json: &sample_metadata(),
                image_type: "png",
                image_bytes: b"image-a",
                thumbnail_bytes: b"thumb-a",
                created_at: None,
            })
            .expect("insert image a");
        let image_b = store
            .insert_image(ImageInput {
                id: Some("img-b"),
                metadata_comment_json: &sample_metadata(),
                image_type: "png",
                image_bytes: b"image-b",
                thumbnail_bytes: b"thumb-b",
                created_at: None,
            })
            .expect("insert image b");

        let cat_a = store.add_category("cat-a").expect("add category a");
        let cat_b = store.add_category("cat-b").expect("add category b");
        store
            .assign_image_to_category(&image_a, &cat_a)
            .expect("assign image a");
        store
            .assign_image_to_category(&image_b, &cat_b)
            .expect("assign image b");

        let page = store
            .load_thumbnails_by_category_id(&cat_a, 20, 0)
            .expect("load thumbnails by category");
        assert_eq!(page.total, 1);
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].id, image_a);
    }

    #[test]
    fn load_captions_excludes_orphan_rows() {
        let conn = Connection::open_in_memory().expect("in-memory db");
        let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");

        store
            .insert_image(ImageInput {
                id: Some("img-1"),
                metadata_comment_json: &sample_metadata(),
                image_type: "png",
                image_bytes: b"image",
                thumbnail_bytes: b"thumb",
                created_at: None,
            })
            .expect("insert image");

        store
            .conn
            .execute("DELETE FROM v2_image_captions", [])
            .expect("delete all caption links");

        let captions = store.load_captions().expect("load captions");
        assert!(captions.is_empty());
    }

    #[test]
    fn caption_upsert_reuses_existing_tags() {
        let conn = Connection::open_in_memory().expect("in-memory db");
        let store = VaultStore::create(conn, LockMode::Open, None).expect("open vault create");

        store
            .insert_image(ImageInput {
                id: Some("img-1"),
                metadata_comment_json: &sample_metadata(),
                image_type: "png",
                image_bytes: b"image",
                thumbnail_bytes: b"thumb",
                created_at: None,
            })
            .expect("insert image 1");
        store
            .insert_image(ImageInput {
                id: Some("img-2"),
                metadata_comment_json: &sample_metadata(),
                image_type: "png",
                image_bytes: b"image2",
                thumbnail_bytes: b"thumb2",
                created_at: None,
            })
            .expect("insert image 2");

        let captions_count: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM v2_captions", [], |row| row.get(0))
            .expect("count captions");
        let links_count: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM v2_image_captions", [], |row| {
                row.get(0)
            })
            .expect("count links");

        assert_eq!(captions_count, 6);
        assert_eq!(links_count, 14);
    }
}
