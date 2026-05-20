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

    pub(super) fn find_or_create_caption(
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
}
