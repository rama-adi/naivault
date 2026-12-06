//! The in-place `.naivl` migration the upgrade runs first: schema 1 and 2
//! vaults reach schema 3 in resumable batches, keeping v1 compatibility
//! (`backcompat_target = 1`: no discard, no VACUUM), so the migrated file
//! still opens in older NaiVault builds.

use rusqlite::{OptionalExtension, params};
use sha2::{Digest, Sha256};

use crate::error::StoreError;
use crate::legacy::schema::{
    CURRENT_SCHEMA_VERSION, REDUNDANT_V2_INDEXES, V2_SCHEMA_VERSION, read_schema_version,
    write_backcompat_target, write_current_schema_version,
};
use crate::legacy::store::VaultStore;
use crate::metadata::{
    CharaCaptionPayload, CommentMetadata, extract_base_caption, extract_chara_payload,
    split_caption_tokens,
};
use crate::records::MigrationBatch;

/// Images whose thumbnail is still stored in `images.thumbnail` (2 -> 3).
const PENDING_THUMBNAIL_ROWS: &str = "
    SELECT rowid FROM images INDEXED BY idx_images_compression_stats
    WHERE length(thumbnail) > 0";

/// Schema 1 vaults also have images without v2 metadata (1 -> 2).
const PENDING_V1_ROWS: &str = "
    SELECT rowid FROM images
    WHERE id NOT IN (SELECT image_id FROM v2_image_metadata)
    UNION
    SELECT rowid FROM images INDEXED BY idx_images_compression_stats
    WHERE length(thumbnail) > 0";

/// The level `.naivl` compressed metadata JSON with.
const METADATA_COMPRESSION_LEVEL: i32 = 1;

impl VaultStore {
    pub fn schema_version(&self) -> Result<u32, StoreError> {
        read_schema_version(&self.conn)
    }

    pub fn needs_schema_migration(&self) -> Result<bool, StoreError> {
        Ok(self.schema_version()? < CURRENT_SCHEMA_VERSION)
    }

    fn count_images(&self) -> Result<u32, StoreError> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM images", [], |row| row.get(0))?;
        Ok(count.max(0) as u32)
    }

    /// Migrates up to `limit` images to schema 3. Each image is migrated
    /// completely in one batch (v2 metadata and tag links if it has none,
    /// then its thumbnail moved into `image_thumbnails`); every batch
    /// commits on its own, so an interrupted migration resumes.
    pub fn migrate_batch(&self, limit: usize) -> Result<MigrationBatch, StoreError> {
        let total = self.count_images()?;
        let version = self.schema_version()?;
        if version >= CURRENT_SCHEMA_VERSION {
            return Ok(MigrationBatch {
                schema_version: version,
                processed: total,
                remaining: 0,
                total,
                finalized: true,
            });
        }
        let pending_rows = if version < V2_SCHEMA_VERSION {
            PENDING_V1_ROWS
        } else {
            PENDING_THUMBNAIL_ROWS
        };
        let remaining_before: i64 = self.conn.query_row(
            &format!("SELECT COUNT(*) FROM ({pending_rows})"),
            [],
            |row| row.get(0),
        )?;
        let mut stmt = self.conn.prepare(&format!(
            "SELECT p.rowid, i.id, i.base_caption, i.charas_caption,
                    i.id NOT IN (SELECT image_id FROM v2_image_metadata)
             FROM ({pending_rows}) p
             INNER JOIN images i ON i.rowid = p.rowid
             ORDER BY p.rowid
             LIMIT ?1"
        ))?;
        let rows = stmt.query_map(params![limit.max(1) as i64], |row| {
            let needs_metadata: bool = row.get(4)?;
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                if needs_metadata {
                    Some((row.get::<_, Vec<u8>>(2)?, row.get::<_, Vec<u8>>(3)?))
                } else {
                    None
                },
            ))
        })?;
        let mut batch = Vec::new();
        for row in rows {
            let (rowid, id, legacy_captions) = row?;
            let metadata_json = legacy_captions
                .map(|(base, charas)| {
                    legacy_metadata_json(
                        &self.decrypt_string(&base)?,
                        &self.decrypt_string(&charas)?,
                    )
                })
                .transpose()?;
            batch.push((rowid, id, metadata_json));
        }
        drop(stmt);
        let batch_len = batch.len() as u32;

        let tx = self.conn.unchecked_transaction()?;
        for (rowid, id, metadata_json) in batch {
            if let Some(metadata_json) = metadata_json {
                self.store_metadata_json(&id, &metadata_json)?;
                // The backfill JSON is built from the same extractors, so
                // parsing it back reproduces the original captions.
                let parsed: CommentMetadata = serde_json::from_str(&metadata_json)?;
                self.index_caption_tokens(&id, extract_base_caption(&parsed), "generic", None)?;
                for (idx, chara) in extract_chara_payload(&parsed).iter().enumerate() {
                    self.index_caption_tokens(&id, &chara.captions, "chara", Some(idx as i64))?;
                }
            }
            self.move_thumbnail_out_of_images(rowid)?;
        }
        tx.commit()?;

        let remaining = (remaining_before.max(0) as u32).saturating_sub(batch_len);
        if remaining == 0 {
            let tx = self.conn.unchecked_transaction()?;
            for index in REDUNDANT_V2_INDEXES {
                self.conn
                    .execute_batch(&format!("DROP INDEX IF EXISTS {index}"))?;
            }
            self.conn.execute_batch(
                "CREATE INDEX IF NOT EXISTS idx_images_id_created_at ON images(id, created_at)",
            )?;
            write_current_schema_version(&self.conn)?;
            write_backcompat_target(&self.conn, Some(1))?;
            tx.commit()?;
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

    fn store_metadata_json(&self, image_id: &str, metadata_json: &str) -> Result<(), StoreError> {
        let compressed = zstd::encode_all(metadata_json.as_bytes(), METADATA_COMPRESSION_LEVEL)
            .map_err(|_| StoreError::InvalidMetadata("metadata compress"))?;
        self.conn
            .prepare_cached(
                "INSERT INTO v2_image_metadata (image_id, metadata_json) VALUES (?1, ?2)
                 ON CONFLICT(image_id) DO UPDATE SET metadata_json = excluded.metadata_json",
            )?
            .execute(params![image_id, self.encrypt_bytes(&compressed)?])?;
        Ok(())
    }

    fn index_caption_tokens(
        &self,
        image_id: &str,
        caption: &str,
        caption_type: &str,
        chara_idx: Option<i64>,
    ) -> Result<(), StoreError> {
        for token in split_caption_tokens(caption) {
            let caption_id = self.find_or_create_caption(&token, caption_type)?;
            self.conn
                .prepare_cached(
                    "INSERT OR IGNORE INTO v2_image_captions (image_id, caption_id, chara_idx)
                     VALUES (?1, ?2, ?3)",
                )?
                .execute(params![image_id, caption_id, chara_idx])?;
        }
        Ok(())
    }

    /// The v2 caption row for `(type, text)`, matched by its keyed lookup
    /// hash (or the pre-v2 hash when the type agrees), created if missing.
    fn find_or_create_caption(&self, text: &str, caption_type: &str) -> Result<String, StoreError> {
        let lookup = self.lookup_hash(&[
            b"naivault-caption-v2\0",
            caption_type.as_bytes(),
            b"\0",
            text.as_bytes(),
        ]);
        let legacy_lookup = self.lookup_hash(&[text.as_bytes()]);
        let mut select = self
            .conn
            .prepare_cached("SELECT id FROM v2_captions WHERE lookup_hash = ?1 AND type = ?2")?;
        for hash in [&lookup, &legacy_lookup] {
            if let Some(id) = select
                .query_row(params![hash, caption_type], |row| row.get(0))
                .optional()?
            {
                return Ok(id);
            }
        }
        drop(select);
        let id = uuid::Uuid::new_v4().to_string();
        self.conn
            .prepare_cached(
                "INSERT INTO v2_captions (id, text, type, parent_id, lookup_hash, created_at)
                 VALUES (?1, ?2, ?3, NULL, ?4, ?5)",
            )?
            .execute(params![
                id,
                self.encrypt_bytes(text.as_bytes())?,
                caption_type,
                lookup,
                nvlhd::Timestamp::now().unix_secs()
            ])?;
        Ok(id)
    }

    fn lookup_hash(&self, parts: &[&[u8]]) -> Vec<u8> {
        let mut hasher = Sha256::new();
        hasher.update(self.vault_key);
        for part in parts {
            hasher.update(part);
        }
        hasher.finalize().to_vec()
    }

    /// Schema 2 -> 3 for one image: copies `images.thumbnail` into
    /// `image_thumbnails` and empties it.
    fn move_thumbnail_out_of_images(&self, rowid: i64) -> Result<(), StoreError> {
        self.conn
            .prepare_cached(
                "INSERT INTO image_thumbnails (image_id, codec, original_size, thumbnail)
                 SELECT id, thumbnail_codec, thumbnail_original_size, thumbnail
                 FROM images WHERE rowid = ?1 AND length(thumbnail) > 0
                 ON CONFLICT (image_id) DO UPDATE SET
                    codec = excluded.codec,
                    original_size = excluded.original_size,
                    thumbnail = excluded.thumbnail",
            )?
            .execute(params![rowid])?;
        self.conn
            .prepare_cached(
                "UPDATE images SET thumbnail = X'', thumbnail_original_size = NULL
                 WHERE rowid = ?1 AND length(thumbnail) > 0",
            )?
            .execute(params![rowid])?;
        Ok(())
    }
}

/// The metadata JSON a schema 1 image gets from its caption columns. v1
/// rows may hold truncated or hand-edited JSON; an unreadable character
/// payload degrades to "no character captions" rather than failing.
fn legacy_metadata_json(base_caption: &str, charas_caption: &str) -> Result<String, StoreError> {
    let charas = serde_json::from_str::<Vec<CharaCaptionPayload>>(charas_caption)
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
            "caption": { "base_caption": base_caption, "char_captions": charas },
            "use_coords": false,
            "use_order": true,
            "legacy_uc": false
        },
        "v4_negative_prompt": {
            "caption": { "base_caption": "", "char_captions": [] },
            "use_coords": false,
            "use_order": false,
            "legacy_uc": false
        },
        "naivault_backfill": { "source_schema_version": 1, "lossy": true }
    }))?)
}
