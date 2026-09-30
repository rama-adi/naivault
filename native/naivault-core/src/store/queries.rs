use super::*;
use rusqlite::types::Value;

/// Builds a comma-separated `?,?,?` list for SQL `IN (...)` clauses.
fn placeholders(count: usize) -> String {
    std::iter::repeat_n("?", count)
        .collect::<Vec<_>>()
        .join(",")
}

impl VaultStore {
    pub(super) fn count_images(&self) -> Result<i64, StoreError> {
        let count = self
            .conn
            .query_row("SELECT COUNT(*) FROM images", [], |row| row.get(0))?;
        Ok(count)
    }

    pub(super) fn count_pending_v2_metadata(&self) -> Result<i64, StoreError> {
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
            "SELECT id, thumbnail, created_at, thumbnail_codec
             FROM images
             ORDER BY created_at DESC, id DESC
             LIMIT ?1 OFFSET ?2",
        )?;
        let rows = stmt.query_map(params![limit as i64, offset as i64], |row| {
            let id: String = row.get(0)?;
            let thumbnail_encrypted: Vec<u8> = row.get(1)?;
            let created_at: i64 = row.get(2)?;
            let thumbnail_codec: i64 = row.get(3)?;
            Ok((id, thumbnail_encrypted, created_at, thumbnail_codec))
        })?;
        let rows_out = rows.collect::<Result<Vec<_>, _>>()?;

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
            "SELECT i.id, i.thumbnail, i.created_at, i.thumbnail_codec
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
            let thumbnail_codec: i64 = row.get(3)?;
            Ok((id, thumbnail_encrypted, created_at, thumbnail_codec))
        })?;
        let rows_out = rows.collect::<Result<Vec<_>, _>>()?;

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

    /// Summaries for exactly these images, in the order given (missing ids are skipped).
    pub fn load_thumbnail_summary_by_ids(
        &self,
        image_ids: &[String],
        limit: usize,
        offset: usize,
    ) -> Result<ThumbnailSummaryPage, StoreError> {
        let limit = limit.clamp(1, MAX_THUMBNAIL_PAGE_SIZE);
        let total = image_ids.len();
        let page_ids = image_ids
            .iter()
            .skip(offset)
            .take(limit)
            .cloned()
            .collect::<Vec<_>>();
        if page_ids.is_empty() {
            return self.build_thumbnail_summary_page(Vec::new(), total, offset);
        }

        let marks = placeholders(page_ids.len());
        let sql = format!("SELECT id, created_at FROM images WHERE id IN ({marks})");
        let mut stmt = self.conn.prepare(&sql)?;
        let mut created_by_id = stmt
            .query_map(params_from_iter(page_ids.iter().map(|id| id.as_str())), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<Result<HashMap<_, _>, _>>()?;
        let rows_out = page_ids
            .into_iter()
            .filter_map(|id| created_by_id.remove(&id).map(|created_at| (id, created_at)))
            .collect::<Vec<_>>();
        self.build_thumbnail_summary_page(rows_out, total, offset)
    }

    pub fn load_filtered_thumbnail_summary(
        &self,
        filter: &ThumbnailSummaryFilter,
        limit: usize,
        offset: usize,
        category_id: Option<&str>,
    ) -> Result<ThumbnailSummaryPage, StoreError> {
        let limit = limit.clamp(1, MAX_THUMBNAIL_PAGE_SIZE);
        let (where_sql, values) = self.filtered_thumbnail_where_clause(filter, category_id)?;
        let count_sql = format!("SELECT COUNT(*) FROM images i WHERE {where_sql}");
        let total_i64: i64 =
            self.conn
                .query_row(&count_sql, params_from_iter(values.iter()), |row| {
                    row.get(0)
                })?;
        let total = total_i64.max(0) as usize;

        let order = match filter.sort {
            ThumbnailSummarySort::Newest => "i.created_at DESC, i.id DESC",
            // Array#sort in the previous implementation is stable, so image
            // IDs remain in the original newest-page order when timestamps tie.
            ThumbnailSummarySort::Oldest => "i.created_at ASC, i.id DESC",
        };
        let sql = format!(
            "SELECT i.id, i.created_at
             FROM images i
             WHERE {where_sql}
             ORDER BY {order}
             LIMIT ? OFFSET ?"
        );
        let mut page_values = values;
        page_values.push(Value::Integer(limit as i64));
        page_values.push(Value::Integer(offset as i64));
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(page_values.iter()), |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
        let rows_out = rows.collect::<Result<Vec<_>, _>>()?;
        self.build_thumbnail_summary_page(rows_out, total, offset)
    }

    fn filtered_thumbnail_where_clause(
        &self,
        filter: &ThumbnailSummaryFilter,
        category_id: Option<&str>,
    ) -> Result<(String, Vec<Value>), StoreError> {
        if filter.caption_type.is_some() != filter.caption_text.is_some() {
            return Err(StoreError::InvalidMetadata(
                "caption type and text must be provided together",
            ));
        }

        let mut clauses = Vec::new();
        let mut values = Vec::new();
        if let Some(min_created_at) = filter.min_created_at {
            clauses.push("i.created_at >= ?".to_string());
            values.push(Value::Integer(min_created_at));
        }

        match filter.category_mode {
            ThumbnailSummaryCategoryMode::Any => {}
            ThumbnailSummaryCategoryMode::Categorized => clauses.push(
                "EXISTS (SELECT 1 FROM category_images ci WHERE ci.image_id = i.id)".to_string(),
            ),
            ThumbnailSummaryCategoryMode::Uncategorized => clauses.push(
                "NOT EXISTS (SELECT 1 FROM category_images ci WHERE ci.image_id = i.id)"
                    .to_string(),
            ),
            ThumbnailSummaryCategoryMode::SelectedAny => {
                if filter.category_ids.is_empty() {
                    clauses.push("0".to_string());
                } else {
                    let marks = placeholders(filter.category_ids.len());
                    clauses.push(format!(
                        "EXISTS (
                            SELECT 1 FROM category_images ci
                            WHERE ci.image_id = i.id AND ci.category_id IN ({marks})
                        )"
                    ));
                    values.extend(filter.category_ids.iter().cloned().map(Value::Text));
                }
            }
            ThumbnailSummaryCategoryMode::SelectedAll => {
                if filter.category_ids.is_empty() {
                    clauses.push("0".to_string());
                } else {
                    let marks = placeholders(filter.category_ids.len());
                    clauses.push(format!(
                        "(
                            SELECT COUNT(DISTINCT ci.category_id)
                            FROM category_images ci
                            WHERE ci.image_id = i.id AND ci.category_id IN ({marks})
                        ) = ?"
                    ));
                    values.extend(filter.category_ids.iter().cloned().map(Value::Text));
                    values.push(Value::Integer(filter.category_ids.len() as i64));
                }
            }
        }

        if let Some(category_id) = category_id {
            clauses.push(
                "EXISTS (
                    SELECT 1 FROM category_images ci
                    WHERE ci.image_id = i.id AND ci.category_id = ?
                )"
                .to_string(),
            );
            values.push(Value::Text(category_id.to_owned()));
        }

        if let (Some(caption_type), Some(caption_text)) = (
            filter.caption_type.as_deref(),
            filter.caption_text.as_deref(),
        ) {
            let (captions_table, image_captions_table) = self.caption_read_tables()?;
            let lookup = self.caption_lookup_hash(caption_text, caption_type);
            let legacy_lookup = self.legacy_caption_lookup_hash(caption_text);
            clauses.push(format!(
                "EXISTS (
                    SELECT 1
                    FROM {image_captions_table} ic
                    INNER JOIN {captions_table} c ON c.id = ic.caption_id
                    WHERE ic.image_id = i.id
                      AND c.type = ?
                      AND c.lookup_hash IN (?, ?)
                )"
            ));
            values.push(Value::Text(caption_type.to_owned()));
            values.push(Value::Blob(lookup));
            values.push(Value::Blob(legacy_lookup));
        }

        Ok((
            if clauses.is_empty() {
                "1".to_string()
            } else {
                clauses.join(" AND ")
            },
            values,
        ))
    }

    pub(super) fn load_all_thumbnail_summary(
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
        let rows_out = rows.collect::<Result<Vec<_>, _>>()?;

        self.build_thumbnail_summary_page(rows_out, total, offset)
    }

    pub(super) fn load_thumbnail_summary_by_category_id(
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
        let rows_out = rows.collect::<Result<Vec<_>, _>>()?;

        self.build_thumbnail_summary_page(rows_out, total, offset)
    }

    pub fn find_image_ids_by_caption(
        &self,
        caption_type: &str,
        normalized_text: &str,
    ) -> Result<Vec<String>, StoreError> {
        let lookup = self.caption_lookup_hash(normalized_text, caption_type);
        let legacy_lookup = self.legacy_caption_lookup_hash(normalized_text);
        let (captions_table, image_captions_table) = self.caption_read_tables()?;
        let sql = format!(
            "SELECT DISTINCT ic.image_id
             FROM {image_captions_table} ic
             INNER JOIN {captions_table} c ON c.id = ic.caption_id
             WHERE c.lookup_hash IN (?1, ?2) AND c.type = ?3"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(params![lookup, legacy_lookup, caption_type])?;
        let mut ids = Vec::new();
        while let Some(row) = rows.next()? {
            ids.push(row.get(0)?);
        }
        Ok(ids)
    }

    pub fn load_image_captions(&self, image_id: &str) -> Result<Vec<CaptionRecord>, StoreError> {
        let mut map = self.load_captions_for_images(&[image_id])?;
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

        let marks = placeholders(page_ids.len());
        let sql = format!(
            "SELECT id, thumbnail, created_at, thumbnail_codec
             FROM images
             WHERE id IN ({marks})"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(
            params_from_iter(page_ids.iter().map(|id| id.as_str())),
            |row| {
                let id: String = row.get(0)?;
                let thumbnail_encrypted: Vec<u8> = row.get(1)?;
                let created_at: i64 = row.get(2)?;
                let thumbnail_codec: i64 = row.get(3)?;
                Ok((id, thumbnail_encrypted, created_at, thumbnail_codec))
            },
        )?;

        let mut rows_by_id = rows
            .map(|row| {
                row.map(|(id, thumbnail, created_at, codec)| (id, (thumbnail, created_at, codec)))
            })
            .collect::<Result<HashMap<_, _>, _>>()?;

        let rows_out = page_ids
            .into_iter()
            .filter_map(|id| {
                rows_by_id
                    .remove(&id)
                    .map(|(thumbnail, created_at, codec)| (id, thumbnail, created_at, codec))
            })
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
            "SELECT c.id, c.text, c.type, COUNT(DISTINCT ic.image_id)
             FROM {captions_table} c
             INNER JOIN {image_captions_table} ic ON ic.caption_id = c.id
             GROUP BY c.id, c.text, c.type
             ORDER BY c.type ASC, c.created_at DESC, c.rowid DESC"
        ))?;
        let rows = stmt.query_map([], |row| {
            let id: String = row.get(0)?;
            let encrypted_text: Vec<u8> = row.get(1)?;
            let caption_type: String = row.get(2)?;
            let image_count: i64 = row.get(3)?;
            Ok((id, encrypted_text, caption_type, image_count))
        })?;

        let mut tags = Vec::new();
        for row in rows {
            tags.push(row?);
        }
        drop(stmt);

        let mut image_ids_by_caption: HashMap<String, Vec<String>> =
            HashMap::with_capacity(tags.len());
        for chunk in tags.chunks(IN_QUERY_CHUNK_SIZE) {
            let marks = placeholders(chunk.len());
            let sql = format!(
                "SELECT DISTINCT caption_id, image_id
                 FROM {image_captions_table}
                 WHERE caption_id IN ({marks})
                 ORDER BY caption_id ASC, image_id ASC"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let mut rows = stmt.query(params_from_iter(chunk.iter().map(|(id, _, _, _)| id)))?;
            while let Some(row) = rows.next()? {
                let caption_id: String = row.get(0)?;
                let image_id: String = row.get(1)?;
                image_ids_by_caption
                    .entry(caption_id)
                    .or_default()
                    .push(image_id);
            }
        }

        let mut out = Vec::with_capacity(tags.len());
        for (id, encrypted_text, caption_type, image_count) in tags {
            out.push(TagSummaryRecord {
                text: self.decrypt_string(&encrypted_text)?,
                caption_type,
                image_count: image_count.max(0) as u32,
                image_ids: image_ids_by_caption.remove(&id).unwrap_or_default(),
            });
        }
        Ok(out)
    }

    pub fn load_full_image_bytes(
        &self,
        image_id: &str,
    ) -> Result<(String, Vec<u8>, i64), StoreError> {
        let (image_type, encrypted_image, created_at, image_codec): (String, Vec<u8>, i64, i64) =
            self.conn.query_row(
                "SELECT type, image, created_at, image_codec FROM images WHERE id = ?1",
                params![image_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?;
        let image_data = self.decrypt_payload(&encrypted_image, image_codec)?;
        Ok((image_type, image_data, created_at))
    }

    pub(super) fn build_thumbnail_page(
        &self,
        rows: Vec<(String, Vec<u8>, i64, i64)>,
        total: usize,
        offset: usize,
    ) -> Result<ThumbnailPage, StoreError> {
        let image_ids = rows
            .iter()
            .map(|(id, _, _, _)| id.as_str())
            .collect::<Vec<_>>();
        let mut captions_by_image = self.load_captions_for_images(&image_ids)?;
        let mut categories_by_image = self.load_categories_for_images(&image_ids)?;

        let mut items = Vec::with_capacity(rows.len());
        for (id, thumbnail_encrypted, created_at, thumbnail_codec) in rows {
            let thumbnail = self.decrypt_payload(&thumbnail_encrypted, thumbnail_codec)?;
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

    pub(super) fn build_thumbnail_summary_page(
        &self,
        rows: Vec<(String, i64)>,
        total: usize,
        offset: usize,
    ) -> Result<ThumbnailSummaryPage, StoreError> {
        let image_ids = rows.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>();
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
            // Clients match summaries with a case-insensitive substring search,
            // so precompute one lowercase blob per row.
            let mut search_text = String::new();
            for text in captions
                .iter()
                .map(|caption| &caption.text)
                .chain(categories.iter().map(|category| &category.title))
            {
                if !search_text.is_empty() {
                    search_text.push('\n');
                }
                search_text.push_str(&text.to_lowercase());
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

    pub(super) fn load_captions_for_images(
        &self,
        image_ids: &[&str],
    ) -> Result<HashMap<String, Vec<CaptionRecord>>, StoreError> {
        let mut grouped: HashMap<String, Vec<CaptionRecord>> = HashMap::new();
        if image_ids.is_empty() {
            return Ok(grouped);
        }
        let (captions_table, image_captions_table) = self.caption_read_tables()?;

        let mut text_cache: HashMap<String, String> = HashMap::new();
        for chunk in image_ids.chunks(IN_QUERY_CHUNK_SIZE) {
            let marks = placeholders(chunk.len());
            let sql = format!(
                "SELECT DISTINCT ic.image_id, c.id, c.text, c.type, c.created_at
                 FROM {image_captions_table} ic
                 INNER JOIN {captions_table} c ON c.id = ic.caption_id
                 WHERE ic.image_id IN ({marks})
                 ORDER BY ic.image_id ASC, c.type ASC, c.created_at DESC, c.rowid DESC"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let mut rows = stmt.query(params_from_iter(chunk.iter().copied()))?;
            while let Some(row) = rows.next()? {
                let image_id: String = row.get(0)?;
                let caption_id: String = row.get(1)?;
                let encrypted_text: Vec<u8> = row.get(2)?;
                let caption_type: String = row.get(3)?;
                let created_at: i64 = row.get(4)?;
                // Caption texts repeat across images; decrypt each once and
                // clone the cached plaintext per row.
                let text = match text_cache.entry(caption_id.clone()) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.get().clone(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        let decrypted = self.decrypt_string(&encrypted_text)?;
                        entry.insert(decrypted.clone());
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

    pub(super) fn caption_read_tables(&self) -> Result<(&'static str, &'static str), StoreError> {
        if self.schema_version()? < CURRENT_SCHEMA_VERSION {
            Ok(("captions", "image_captions"))
        } else {
            Ok(("v2_captions", "v2_image_captions"))
        }
    }

    pub(super) fn load_categories_for_images(
        &self,
        image_ids: &[&str],
    ) -> Result<HashMap<String, Vec<CategoryRecord>>, StoreError> {
        let mut grouped: HashMap<String, Vec<CategoryRecord>> = HashMap::new();
        if image_ids.is_empty() {
            return Ok(grouped);
        }

        let mut title_cache: HashMap<String, String> = HashMap::new();
        for chunk in image_ids.chunks(IN_QUERY_CHUNK_SIZE) {
            let marks = placeholders(chunk.len());
            let sql = format!(
                "SELECT ci.image_id, cat.id, cat.title, cat.created_at
                 FROM category_images ci
                 INNER JOIN categories cat ON cat.id = ci.category_id
                 WHERE ci.image_id IN ({marks})
                 ORDER BY ci.image_id ASC, cat.created_at DESC, cat.rowid DESC"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let mut rows = stmt.query(params_from_iter(chunk.iter().copied()))?;
            while let Some(row) = rows.next()? {
                let image_id: String = row.get(0)?;
                let category_id: String = row.get(1)?;
                let encrypted_title: Vec<u8> = row.get(2)?;
                let created_at: i64 = row.get(3)?;
                // Category titles repeat across images; decrypt each once and
                // clone the cached plaintext per row.
                let title = match title_cache.entry(category_id.clone()) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.get().clone(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        let decrypted = self.decrypt_string(&encrypted_title)?;
                        entry.insert(decrypted.clone());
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
}
