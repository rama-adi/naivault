use super::*;

impl VaultStore {
    pub fn insert_image(&self, input: ImageInput<'_>) -> Result<String, StoreError> {
        self.ensure_tag_rebuild_not_active()?;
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
        self.ensure_tag_rebuild_not_active()?;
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
}
