use super::*;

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

    pub fn migrate_to_v2_batch(
        &self,
        backcompat_target: Option<u32>,
        limit: usize,
    ) -> Result<MigrationBatch, StoreError> {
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
}
