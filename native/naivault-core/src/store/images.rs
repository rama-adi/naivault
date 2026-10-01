use super::*;

impl VaultStore {
    pub fn insert_image(&self, input: ImageInput<'_>) -> Result<String, StoreError> {
        self.mutate_links(
            || self.insert_image_rows(input),
            |index, store, image_id| index.refresh_image(store, image_id),
        )
    }

    fn insert_image_rows(&self, input: ImageInput<'_>) -> Result<String, StoreError> {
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
            self.schema_version()? < V2_SCHEMA_VERSION || self.backcompat_target()? == Some(1);
        let char_payload_json = serde_json::to_string(&char_payload)?;

        let encrypted_base =
            self.encrypt_string(if legacy_backcompat { base_caption } else { "" })?;
        let encrypted_chara = self.encrypt_string(if legacy_backcompat {
            &char_payload_json
        } else {
            "[]"
        })?;
        let compression = self.configured_compression()?;
        let encoded_image = self.encode_payload(input.image_bytes, compression)?;
        let encoded_thumbnail = self.encode_payload(input.thumbnail_bytes, compression)?;
        let encrypted_image = self.encrypt_bytes(&encoded_image)?;
        let encrypted_thumbnail = self.encrypt_bytes(&encoded_thumbnail)?;

        let tx = self.conn.unchecked_transaction()?;
        // The thumbnail goes to image_thumbnails; images.thumbnail stays empty.
        self.conn
            .prepare_cached(
                "INSERT INTO images (
                    id, base_caption, charas_caption, type, image, thumbnail, created_at,
                    image_codec, thumbnail_codec, image_original_size, thumbnail_original_size
                 ) VALUES (?1, ?2, ?3, ?4, ?5, X'', ?6, ?7, ?7, ?8, NULL)",
            )?
            .execute(params![
                image_id,
                encrypted_base,
                encrypted_chara,
                input.image_type,
                encrypted_image,
                created_at,
                compression.codec(),
                input.image_bytes.len() as i64,
            ])?;
        self.conn
            .prepare_cached(
                "INSERT INTO image_thumbnails (image_id, codec, original_size, thumbnail)
                 VALUES (?1, ?2, ?3, ?4)",
            )?
            .execute(params![
                image_id,
                compression.codec(),
                input.thumbnail_bytes.len() as i64,
                encrypted_thumbnail,
            ])?;
        self.store_metadata_json(&image_id, input.metadata_comment_json)?;

        self.index_caption_links(&image_id, base_caption, "generic", None, legacy_backcompat)?;
        for (idx, row) in char_payload.iter().enumerate() {
            self.index_caption_links(
                &image_id,
                &row.captions,
                "chara",
                Some(idx as i64),
                legacy_backcompat,
            )?;
            if let Some(undesired) = row.undesired_content.as_deref() {
                self.index_caption_links(
                    &image_id,
                    undesired,
                    "chara_undesired",
                    Some(idx as i64),
                    legacy_backcompat,
                )?;
            }
        }
        self.index_caption_links(
            &image_id,
            undesired_content,
            "undesired",
            None,
            legacy_backcompat,
        )?;

        tx.commit()?;
        Ok(image_id)
    }

    /// Indexes caption tokens into the v2 tag tables, and additionally into
    /// the legacy v1 tables while the vault still serves a v1 back-compat target.
    fn index_caption_links(
        &self,
        image_id: &str,
        caption: &str,
        caption_type: &str,
        chara_idx: Option<i64>,
        include_legacy: bool,
    ) -> Result<(), StoreError> {
        for token in split_caption_tokens(caption) {
            self.insert_caption_link(image_id, &token, caption_type, chara_idx, false)?;
            if include_legacy {
                self.insert_caption_link(image_id, &token, caption_type, chara_idx, true)?;
            }
        }
        Ok(())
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
        let compression = self.configured_compression()?;
        let encoded_thumbnail = self.encode_payload(thumbnail_bytes, compression)?;
        let encrypted_thumbnail = self.encrypt_bytes(&encoded_thumbnail)?;
        let tx = self.conn.unchecked_transaction()?;
        let updated = self.conn.execute(
            "INSERT INTO image_thumbnails (image_id, codec, original_size, thumbnail)
             SELECT id, ?2, ?3, ?4 FROM images WHERE id = ?1
             ON CONFLICT (image_id) DO UPDATE SET
                codec = excluded.codec,
                original_size = excluded.original_size,
                thumbnail = excluded.thumbnail",
            params![
                image_id,
                compression.codec(),
                thumbnail_bytes.len() as i64,
                encrypted_thumbnail
            ],
        )?;
        // Drop a copy a schema 3 migration has not moved yet, so it cannot
        // shadow this one.
        self.conn.execute(
            "UPDATE images SET thumbnail = X'', thumbnail_original_size = NULL
             WHERE id = ?1 AND length(thumbnail) > 0",
            params![image_id],
        )?;
        tx.commit()?;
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
        self.mutate_links(
            || self.delete_image_rows(image_id),
            |index, _, _| {
                index.forget_image(image_id);
                Ok(())
            },
        )
    }

    fn delete_image_rows(&self, image_id: &str) -> Result<bool, StoreError> {
        const CAPTION_TABLES: [(&str, &str); 2] = [
            ("v2_captions", "v2_image_captions"),
            ("captions", "image_captions"),
        ];
        self.ensure_tag_rebuild_not_active()?;
        let tx = self.conn.unchecked_transaction()?;
        // Only this image's captions can become orphans. Collect them before
        // unlinking instead of sweeping every caption against every link.
        let mut linked_captions = Vec::with_capacity(CAPTION_TABLES.len());
        for (_, image_captions_table) in CAPTION_TABLES {
            let mut stmt = self.conn.prepare_cached(&format!(
                "SELECT DISTINCT caption_id FROM {image_captions_table} WHERE image_id = ?1"
            ))?;
            let ids = stmt
                .query_map(params![image_id], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            linked_captions.push(ids);
        }
        // Imported v1 vaults may predate foreign-key cascades. Remove their
        // links explicitly before deleting the image.
        for table in [
            "category_images",
            "v2_image_captions",
            "image_captions",
            "image_thumbnails",
        ] {
            self.conn
                .prepare_cached(&format!("DELETE FROM {table} WHERE image_id = ?1"))?
                .execute(params![image_id])?;
        }
        let deleted_images = self
            .conn
            .execute("DELETE FROM images WHERE id = ?1", params![image_id])?;
        if deleted_images == 0 {
            tx.commit()?;
            return Ok(false);
        }

        for ((captions_table, image_captions_table), caption_ids) in
            CAPTION_TABLES.into_iter().zip(linked_captions)
        {
            let mut stmt = self.conn.prepare_cached(&format!(
                "DELETE FROM {captions_table}
                 WHERE id = ?1
                   AND NOT EXISTS (SELECT 1 FROM {image_captions_table} WHERE caption_id = ?1)"
            ))?;
            for caption_id in caption_ids {
                stmt.execute(params![caption_id])?;
            }
        }
        tx.commit()?;
        Ok(true)
    }
}
