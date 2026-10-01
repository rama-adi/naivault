use super::*;

impl VaultStore {
    pub(super) fn insert_caption_link(
        &self,
        image_id: &str,
        text: &str,
        caption_type: &str,
        chara_idx: Option<i64>,
        legacy: bool,
    ) -> Result<(), StoreError> {
        let (captions_table, image_captions_table) = if legacy {
            ("captions", "image_captions")
        } else {
            ("v2_captions", "v2_image_captions")
        };
        self.insert_caption_link_in_tables(
            captions_table,
            image_captions_table,
            image_id,
            text,
            caption_type,
            chara_idx,
        )
    }

    pub(super) fn index_v2_caption_tokens(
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

    pub(super) fn discard_legacy_v1_metadata(&self) -> Result<(), StoreError> {
        // VACUUM may renumber caption rowids, which order the link index.
        self.invalidate_link_index();
        let encrypted_base = self.encrypt_string("")?;
        let encrypted_chara = self.encrypt_string("[]")?;
        self.conn.execute(
            "UPDATE images SET base_caption = ?1, charas_caption = ?2",
            params![encrypted_base, encrypted_chara],
        )?;
        self.conn.execute("DELETE FROM image_captions", [])?;
        self.conn.execute("DELETE FROM captions", [])?;
        self.conn.execute_batch("VACUUM")?;
        journal::checkpoint_truncate(&self.conn);
        Ok(())
    }

    pub(super) fn insert_caption_link_in_tables(
        &self,
        captions_table: &str,
        image_captions_table: &str,
        image_id: &str,
        text: &str,
        caption_type: &str,
        chara_idx: Option<i64>,
    ) -> Result<(), StoreError> {
        let caption_id =
            self.find_or_create_caption_in_table(captions_table, text, caption_type)?;
        // An image indexes ~100 tokens per insert; cached statements skip
        // re-preparing the same SQL for every one of them.
        self.conn
            .prepare_cached(&format!(
                "INSERT OR IGNORE INTO {image_captions_table} (image_id, caption_id, chara_idx)
                 VALUES (?1, ?2, ?3)"
            ))?
            .execute(params![image_id, caption_id, chara_idx])?;
        Ok(())
    }

    fn find_or_create_caption_in_table(
        &self,
        table: &str,
        text: &str,
        caption_type: &str,
    ) -> Result<String, StoreError> {
        let lookup = self.caption_lookup_hash(text, caption_type);
        let mut select = self.conn.prepare_cached(&format!(
            "SELECT id FROM {table} WHERE lookup_hash = ?1 AND type = ?2"
        ))?;
        if let Some(id) = select
            .query_row(params![&lookup, caption_type], |row| row.get(0))
            .optional()?
        {
            return Ok(id);
        }
        // Vaults created before type-domain separation use the old hash. Reuse
        // an old row only when its type agrees; a conflicting type gets a new,
        // domain-separated row and will be repaired fully by tag rebuild.
        let legacy_lookup = self.legacy_caption_lookup_hash(text);
        if let Some(id) = select
            .query_row(params![&legacy_lookup, caption_type], |row| row.get(0))
            .optional()?
        {
            return Ok(id);
        }

        let id = Uuid::new_v4().to_string();
        let encrypted = self.encrypt_string(text)?;
        let created_at = unix_timestamp_now();
        // lookup_hash is UNIQUE and this is a plain INSERT, so success means
        // the new row is the caption's only row.
        self.conn
            .prepare_cached(&format!(
                "INSERT INTO {table} (id, text, type, parent_id, lookup_hash, created_at)
                 VALUES (?1, ?2, ?3, NULL, ?4, ?5)"
            ))?
            .execute(params![id, encrypted, caption_type, lookup, created_at])?;
        Ok(id)
    }
}
