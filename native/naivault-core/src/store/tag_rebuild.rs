use super::*;

const ACTIVE_KEY: &str = "tag_rebuild_active";
const TOTAL_KEY: &str = "tag_rebuild_total";
const REBUILD_V1_KEY: &str = "tag_rebuild_v1";
const REBUILD_V2_KEY: &str = "tag_rebuild_v2";

const V1_CAPTIONS: &str = "tag_rebuild_v1_captions";
const V1_LINKS: &str = "tag_rebuild_v1_image_captions";
const V2_CAPTIONS: &str = "tag_rebuild_v2_captions";
const V2_LINKS: &str = "tag_rebuild_v2_image_captions";

#[derive(Clone, Copy)]
struct RebuildTargets {
    v1: bool,
    v2: bool,
}

impl VaultStore {
    pub fn rebuild_tags_batch(&self, limit: usize) -> Result<TagRebuildBatch, StoreError> {
        if !self.tag_rebuild_is_active()? {
            self.start_tag_rebuild()?;
        }

        let targets = self.tag_rebuild_targets()?;
        let total = self.tag_rebuild_total()?;
        let limit = limit.clamp(1, IN_QUERY_CHUNK_SIZE);
        let image_ids = self.pending_tag_rebuild_images(limit)?;

        if image_ids.is_empty() {
            self.finalize_tag_rebuild(targets)?;
            return Ok(TagRebuildBatch {
                processed: total,
                remaining: 0,
                total,
                finalized: true,
            });
        }

        let mut metadata = Vec::with_capacity(image_ids.len());
        for image_id in &image_ids {
            metadata.push((
                image_id.as_str(),
                self.load_tag_rebuild_metadata(image_id, targets.v2)?,
            ));
        }

        let tx = self.conn.unchecked_transaction()?;
        for (image_id, parsed) in metadata {
            if targets.v2 {
                self.index_metadata_into_tables(image_id, &parsed, V2_CAPTIONS, V2_LINKS)?;
            }
            if targets.v1 {
                self.index_metadata_into_tables(image_id, &parsed, V1_CAPTIONS, V1_LINKS)?;
            }
            self.conn.execute(
                "DELETE FROM tag_rebuild_pending WHERE image_id = ?1",
                params![image_id],
            )?;
        }
        tx.commit()?;

        let remaining = self.pending_tag_rebuild_count()?;
        if remaining == 0 {
            self.finalize_tag_rebuild(targets)?;
        }
        Ok(TagRebuildBatch {
            processed: total.saturating_sub(remaining),
            remaining,
            total,
            finalized: remaining == 0,
        })
    }

    pub fn cancel_tag_rebuild(&self) -> Result<bool, StoreError> {
        if !self.tag_rebuild_is_active()? {
            return Ok(false);
        }

        let tx = self.conn.unchecked_transaction()?;
        self.clear_tag_rebuild_working_state()?;
        tx.commit()?;
        Ok(true)
    }

    pub(super) fn ensure_tag_rebuild_not_active(&self) -> Result<(), StoreError> {
        if self.tag_rebuild_is_active()? {
            return Err(StoreError::InvalidMetadata("tag rebuild is active"));
        }
        Ok(())
    }

    fn start_tag_rebuild(&self) -> Result<(), StoreError> {
        let schema_version = self.schema_version()?;
        let targets = RebuildTargets {
            v1: schema_version < CURRENT_SCHEMA_VERSION || self.backcompat_target()? == Some(1),
            v2: schema_version >= CURRENT_SCHEMA_VERSION,
        };
        let total = self.count_images()?.max(0) as u32;

        let tx = self.conn.unchecked_transaction()?;
        self.conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS tag_rebuild_pending (
                image_id TEXT PRIMARY KEY
            );
            CREATE TABLE IF NOT EXISTS tag_rebuild_v1_captions (
                id TEXT PRIMARY KEY,
                text BLOB NOT NULL,
                type TEXT NOT NULL,
                parent_id TEXT NULL,
                lookup_hash BLOB NOT NULL UNIQUE,
                created_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS tag_rebuild_v1_image_captions (
                image_id TEXT NOT NULL,
                caption_id TEXT NOT NULL,
                chara_idx INTEGER NULL,
                PRIMARY KEY (image_id, caption_id, chara_idx)
            );
            CREATE TABLE IF NOT EXISTS tag_rebuild_v2_captions (
                id TEXT PRIMARY KEY,
                text BLOB NOT NULL,
                type TEXT NOT NULL,
                parent_id TEXT NULL,
                lookup_hash BLOB NOT NULL UNIQUE,
                created_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS tag_rebuild_v2_image_captions (
                image_id TEXT NOT NULL,
                caption_id TEXT NOT NULL,
                chara_idx INTEGER NULL,
                PRIMARY KEY (image_id, caption_id, chara_idx)
            );
            CREATE INDEX IF NOT EXISTS idx_tag_rebuild_v1_links_caption ON tag_rebuild_v1_image_captions(caption_id, image_id);
            CREATE INDEX IF NOT EXISTS idx_tag_rebuild_v2_links_caption ON tag_rebuild_v2_image_captions(caption_id, image_id);
            ",
        )?;
        self.clear_tag_rebuild_working_state()?;
        self.conn.execute(
            "INSERT INTO tag_rebuild_pending (image_id) SELECT id FROM images",
            [],
        )?;
        set_meta(&self.conn, ACTIVE_KEY, b"1")?;
        set_meta(&self.conn, TOTAL_KEY, total.to_string().as_bytes())?;
        set_meta(
            &self.conn,
            REBUILD_V1_KEY,
            if targets.v1 { b"1" } else { b"0" },
        )?;
        set_meta(
            &self.conn,
            REBUILD_V2_KEY,
            if targets.v2 { b"1" } else { b"0" },
        )?;
        tx.commit()?;
        Ok(())
    }

    fn finalize_tag_rebuild(&self, targets: RebuildTargets) -> Result<(), StoreError> {
        self.invalidate_link_index();
        let tx = self.conn.unchecked_transaction()?;
        if targets.v1 {
            self.replace_tag_tables("captions", "image_captions", V1_CAPTIONS, V1_LINKS)?;
        }
        if targets.v2 {
            self.replace_tag_tables("v2_captions", "v2_image_captions", V2_CAPTIONS, V2_LINKS)?;
        }
        self.clear_tag_rebuild_working_state()?;
        tx.commit()?;
        Ok(())
    }

    fn replace_tag_tables(
        &self,
        captions_table: &str,
        image_captions_table: &str,
        rebuilt_captions_table: &str,
        rebuilt_links_table: &str,
    ) -> Result<(), StoreError> {
        self.conn
            .execute(&format!("DELETE FROM {image_captions_table}"), [])?;
        self.conn
            .execute(&format!("DELETE FROM {captions_table}"), [])?;
        self.conn.execute(
            &format!(
                "INSERT INTO {captions_table} (id, text, type, parent_id, lookup_hash, created_at)
                 SELECT id, text, type, parent_id, lookup_hash, created_at FROM {rebuilt_captions_table}"
            ),
            [],
        )?;
        self.conn.execute(
            &format!(
                "INSERT INTO {image_captions_table} (image_id, caption_id, chara_idx)
                 SELECT image_id, caption_id, chara_idx FROM {rebuilt_links_table}"
            ),
            [],
        )?;
        Ok(())
    }

    fn clear_tag_rebuild_working_state(&self) -> Result<(), StoreError> {
        self.conn.execute("DELETE FROM tag_rebuild_pending", [])?;
        self.conn.execute(&format!("DELETE FROM {V1_LINKS}"), [])?;
        self.conn
            .execute(&format!("DELETE FROM {V1_CAPTIONS}"), [])?;
        self.conn.execute(&format!("DELETE FROM {V2_LINKS}"), [])?;
        self.conn
            .execute(&format!("DELETE FROM {V2_CAPTIONS}"), [])?;
        self.conn.execute(
            "DELETE FROM vault_metadata WHERE key IN (?1, ?2, ?3, ?4)",
            params![ACTIVE_KEY, TOTAL_KEY, REBUILD_V1_KEY, REBUILD_V2_KEY],
        )?;
        Ok(())
    }

    fn tag_rebuild_is_active(&self) -> Result<bool, StoreError> {
        Ok(get_meta(&self.conn, ACTIVE_KEY)?.as_deref() == Some(b"1"))
    }

    fn tag_rebuild_targets(&self) -> Result<RebuildTargets, StoreError> {
        Ok(RebuildTargets {
            v1: get_meta(&self.conn, REBUILD_V1_KEY)?.as_deref() == Some(b"1"),
            v2: get_meta(&self.conn, REBUILD_V2_KEY)?.as_deref() == Some(b"1"),
        })
    }

    fn tag_rebuild_total(&self) -> Result<u32, StoreError> {
        let bytes = get_meta(&self.conn, TOTAL_KEY)?
            .ok_or(StoreError::InvalidMetadata("tag rebuild total missing"))?;
        std::str::from_utf8(&bytes)
            .ok()
            .and_then(|value| value.parse().ok())
            .ok_or(StoreError::InvalidMetadata("tag rebuild total invalid"))
    }

    fn pending_tag_rebuild_count(&self) -> Result<u32, StoreError> {
        let count: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM tag_rebuild_pending", [], |row| {
                    row.get(0)
                })?;
        Ok(count.max(0) as u32)
    }

    fn pending_tag_rebuild_images(&self, limit: usize) -> Result<Vec<String>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT image_id FROM tag_rebuild_pending ORDER BY image_id ASC LIMIT ?1")?;
        let rows = stmt.query_map(params![limit as i64], |row| row.get(0))?;
        rows.collect::<Result<Vec<String>, _>>()
            .map_err(StoreError::from)
    }

    fn load_tag_rebuild_metadata(
        &self,
        image_id: &str,
        prefer_v2_metadata: bool,
    ) -> Result<CommentMetadata, StoreError> {
        if prefer_v2_metadata && let Some(json) = self.load_image_metadata_json(image_id)? {
            return Ok(serde_json::from_str(&json)?);
        }
        let (base, charas): (Vec<u8>, Vec<u8>) = self.conn.query_row(
            "SELECT base_caption, charas_caption FROM images WHERE id = ?1",
            params![image_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let json =
            legacy_metadata_json(&self.decrypt_string(&base)?, &self.decrypt_string(&charas)?)?;
        Ok(serde_json::from_str(&json)?)
    }

    fn index_metadata_into_tables(
        &self,
        image_id: &str,
        metadata: &CommentMetadata,
        captions_table: &str,
        image_captions_table: &str,
    ) -> Result<(), StoreError> {
        let base_caption = extract_base_caption(metadata);
        let undesired_content = extract_undesired_content(metadata);
        let char_payload = extract_chara_payload(metadata);

        self.index_caption_tokens_into_tables(
            image_id,
            base_caption,
            "generic",
            None,
            captions_table,
            image_captions_table,
        )?;
        self.index_caption_tokens_into_tables(
            image_id,
            undesired_content,
            "undesired",
            None,
            captions_table,
            image_captions_table,
        )?;
        for (idx, row) in char_payload.iter().enumerate() {
            self.index_caption_tokens_into_tables(
                image_id,
                &row.captions,
                "chara",
                Some(idx as i64),
                captions_table,
                image_captions_table,
            )?;
            if let Some(undesired) = &row.undesired_content {
                self.index_caption_tokens_into_tables(
                    image_id,
                    undesired,
                    "chara_undesired",
                    Some(idx as i64),
                    captions_table,
                    image_captions_table,
                )?;
            }
        }
        Ok(())
    }

    fn index_caption_tokens_into_tables(
        &self,
        image_id: &str,
        caption: &str,
        caption_type: &str,
        chara_idx: Option<i64>,
        captions_table: &str,
        image_captions_table: &str,
    ) -> Result<(), StoreError> {
        for token in split_caption_tokens(caption) {
            self.insert_caption_link_in_tables(
                captions_table,
                image_captions_table,
                image_id,
                &token,
                caption_type,
                chara_idx,
            )?;
        }
        Ok(())
    }
}
