use super::*;

/// Images whose thumbnail is still stored in `images.thumbnail` (schema 2 -> 3),
/// by rowid. Reads only the compression stats index, which covers
/// `length(thumbnail)`.
const PENDING_THUMBNAIL_ROWS: &str = "
    SELECT rowid FROM images INDEXED BY idx_images_compression_stats
    WHERE length(thumbnail) > 0";

/// Schema 1 vaults also have images without v2 metadata (schema 1 -> 2).
const PENDING_V1_ROWS: &str = "
    SELECT rowid FROM images
    WHERE id NOT IN (SELECT image_id FROM v2_image_metadata)
    UNION
    SELECT rowid FROM images INDEXED BY idx_images_compression_stats
    WHERE length(thumbnail) > 0";

impl VaultStore {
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

    /// Migrates up to `limit` images to the current schema (despite the name,
    /// schema 1 and 2 vaults both end at `CURRENT_SCHEMA_VERSION`). Each image
    /// is migrated completely in one batch: v2 metadata and tag links if it
    /// has none, then its thumbnail moved into `image_thumbnails`. Every batch
    /// commits on its own, so an interrupted migration resumes where it
    /// stopped, and reads stay correct in between (thumbnails not moved yet
    /// are read from `images`).
    pub fn migrate_to_v2_batch(
        &self,
        backcompat_target: Option<u32>,
        limit: usize,
    ) -> Result<MigrationBatch, StoreError> {
        self.invalidate_link_index();
        self.ensure_tag_rebuild_not_active()?;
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

        // Only schema 1 needs the metadata check, which scans `images`.
        let pending_rows = if self.schema_version()? < V2_SCHEMA_VERSION {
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
                .map(|(base_encrypted, charas_encrypted)| {
                    let base_caption = self.decrypt_string(&base_encrypted)?;
                    let charas_caption = self.decrypt_string(&charas_encrypted)?;
                    legacy_metadata_json(&base_caption, &charas_caption)
                })
                .transpose()?;
            batch.push((rowid, id, metadata_json));
        }
        let batch_len = batch.len() as u32;
        drop(stmt);

        let tx = self.conn.unchecked_transaction()?;
        for (rowid, id, metadata_json) in batch {
            if let Some(metadata_json) = metadata_json {
                self.store_metadata_json(&id, &metadata_json)?;
                // The backfill JSON was built from the same extractors below, so
                // parsing it into CommentMetadata reproduces the original captions.
                let parsed: CommentMetadata = serde_json::from_str(&metadata_json)?;
                self.index_v2_caption_tokens(&id, extract_base_caption(&parsed), "generic", None)?;
                for (idx, chara) in extract_chara_payload(&parsed).iter().enumerate() {
                    self.index_v2_caption_tokens(&id, &chara.captions, "chara", Some(idx as i64))?;
                }
            }
            self.move_thumbnail_out_of_images(rowid)?;
        }
        tx.commit()?;

        let remaining = (remaining_before.max(0) as u32).saturating_sub(batch_len);
        if remaining == 0 {
            let tx = self.conn.unchecked_transaction()?;
            apply_v3_indexes(&self.conn)?;
            write_current_schema_version(&self.conn)?;
            write_backcompat_target(&self.conn, backcompat_target)?;
            tx.commit()?;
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

    /// Schema 2 -> 3 for one image: copies `images.thumbnail` into
    /// `image_thumbnails` and empties it, which rewrites the row without the
    /// thumbnail (so the space is reused by the next rows of the batch).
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

/// The index layout of schema 3, applied to new vaults and at the end of a
/// migration: redundant indexes dropped, and `(id, created_at)` covering
/// index added for lookups by id (`images.created_at` sits after the image
/// blob, so reading it from the table walks the blob's overflow chain).
pub(super) fn apply_v3_indexes(conn: &Connection) -> Result<(), StoreError> {
    for index in REDUNDANT_V2_INDEXES {
        conn.execute_batch(&format!("DROP INDEX IF EXISTS {index}"))?;
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_images_id_created_at ON images(id, created_at)",
    )?;
    Ok(())
}
