use super::compression::decrypt_payload;
use super::link_index::LinkIndex;
use super::*;
use rayon::prelude::*;
use rusqlite::types::Value;

/// One gallery row. `payload` is `(codec, encrypted thumbnail)`, or `None`
/// while the image has no `image_thumbnails` row.
pub(super) struct ThumbnailRow {
    id: String,
    created_at: i64,
    payload: Option<(i64, Vec<u8>)>,
}

/// Row shape: id, created_at, image_thumbnails.codec, image_thumbnails.thumbnail.
fn thumbnail_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ThumbnailRow> {
    let codec: Option<i64> = row.get(2)?;
    Ok(ThumbnailRow {
        id: row.get(0)?,
        created_at: row.get(1)?,
        payload: match codec {
            Some(codec) => Some((codec, row.get(3)?)),
            None => None,
        },
    })
}

/// Threads that build thumbnail pages. Four measured as fast as one per core
/// (14 here) for 1000-row pages, and twice as fast as one thread; the server
/// itself reads single thumbnails and never starts this pool.
const THUMBNAIL_PAGE_THREADS: usize = 4;
static THUMBNAIL_POOL: std::sync::OnceLock<Result<rayon::ThreadPool, ()>> =
    std::sync::OnceLock::new();

fn thumbnail_pool() -> Result<&'static rayon::ThreadPool, StoreError> {
    THUMBNAIL_POOL
        .get_or_init(|| {
            rayon::ThreadPoolBuilder::new()
                .num_threads(THUMBNAIL_PAGE_THREADS)
                .thread_name(|index| format!("naivault-thumbs-{index}"))
                .build()
                .map_err(|_| ())
        })
        .as_ref()
        .map_err(|_| StoreError::Internal("thumbnail worker pool"))
}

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

        // One join in index order. Paging ids first and looking thumbnails up
        // per row (as the category path does) measured ~25% slower for
        // 1000-row pages, and so did a paging subquery.
        let mut stmt = self.conn.prepare_cached(
            "SELECT i.id, i.created_at, t.codec, t.thumbnail
             FROM images i
             LEFT JOIN image_thumbnails t ON t.image_id = i.id
             ORDER BY i.created_at DESC, i.id DESC
             LIMIT ?1 OFFSET ?2",
        )?;
        let rows = stmt
            .query_map(params![limit as i64, offset as i64], thumbnail_row)?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);

        self.build_thumbnail_page(rows, total, offset)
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

        // Page first, then fetch the page's thumbnails: a single join sorts
        // whole rows, thumbnails included, in a temp b-tree.
        let rows = self.category_page(category_id, limit, offset)?;
        let rows = self.attach_thumbnails(rows)?;
        self.build_thumbnail_page(rows, total, offset)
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
        let images = self.images_by_id()?;
        let sql = format!("SELECT id, created_at FROM {images} WHERE id IN ({marks})");
        let mut stmt = self.conn.prepare(&sql)?;
        let mut created_by_id = stmt
            .query_map(
                params_from_iter(page_ids.iter().map(|id| id.as_str())),
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
            )?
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
        let order = match filter.sort {
            ThumbnailSummarySort::Oldest => "i.created_at ASC, i.id DESC",
            // Array#sort in the previous implementation is stable, so image
            // IDs remain in the original newest-page order when timestamps
            // (or, for caption sorts, captions) tie.
            _ => "i.created_at DESC, i.id DESC",
        };
        let search = filter
            .search
            .as_deref()
            .map(str::trim)
            .filter(|search| !search.is_empty())
            .map(str::to_lowercase);
        let caption_sort = matches!(
            filter.sort,
            ThumbnailSummarySort::CaptionAsc | ThumbnailSummarySort::CaptionDesc
        );
        if search.is_some() || caption_sort {
            let sql = format!(
                "SELECT i.id, i.created_at FROM images i WHERE {where_sql} ORDER BY {order}"
            );
            return self.load_searched_thumbnail_summary(
                &sql,
                values,
                search.as_deref(),
                filter.sort,
                limit,
                offset,
            );
        }

        let count_sql = format!("SELECT COUNT(*) FROM images i WHERE {where_sql}");
        let total_i64: i64 =
            self.conn
                .query_row(&count_sql, params_from_iter(values.iter()), |row| {
                    row.get(0)
                })?;
        let total = total_i64.max(0) as usize;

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

    /// Search and caption sorts are answered from the link index, which
    /// holds the plaintext SQL cannot see: `sql` narrows by date and category
    /// and orders by date, then every row it yields is searched and sorted
    /// here before the page is cut.
    fn load_searched_thumbnail_summary(
        &self,
        sql: &str,
        values: Vec<Value>,
        search: Option<&str>,
        sort: ThumbnailSummarySort,
        limit: usize,
        offset: usize,
    ) -> Result<ThumbnailSummaryPage, StoreError> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt
            .query_map(params_from_iter(values.iter()), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        let rows = self.with_link_index(|index| {
            let mut rows = match search {
                Some(search) => rows
                    .into_iter()
                    .filter(|(id, _)| index.matches_search(id, search))
                    .collect(),
                None => rows,
            };
            if matches!(
                sort,
                ThumbnailSummarySort::CaptionAsc | ThumbnailSummarySort::CaptionDesc
            ) {
                // Lowercase first approximates the client's locale collation;
                // a missing caption sorts as "". Both sorts are stable.
                let mut keyed = rows
                    .into_iter()
                    .map(|row| {
                        let key = index.primary_caption(&row.0).map_or(("", ""), |caption| {
                            (caption.lower.as_str(), caption.text.as_str())
                        });
                        (key, row)
                    })
                    .collect::<Vec<_>>();
                if sort == ThumbnailSummarySort::CaptionAsc {
                    keyed.sort_by(|left, right| left.0.cmp(&right.0));
                } else {
                    keyed.sort_by(|left, right| right.0.cmp(&left.0));
                }
                rows = keyed.into_iter().map(|(_, row)| row).collect();
            }
            Ok(rows)
        })?;
        let total = rows.len();
        let page = rows.into_iter().skip(offset).take(limit).collect();
        self.build_thumbnail_summary_page(page, total, offset)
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

        let rows = self.category_page(category_id, limit, offset)?;
        self.build_thumbnail_summary_page(rows, total, offset)
    }

    /// One page of a category's `(id, created_at)`, newest first.
    fn category_page(
        &self,
        category_id: &str,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<(String, i64)>, StoreError> {
        let images = self.images_by_id()?;
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT i.id, i.created_at
             FROM category_images ci
             INNER JOIN {images} ON i.id = ci.image_id
             WHERE ci.category_id = ?1
             ORDER BY i.created_at DESC, i.id DESC
             LIMIT ?2 OFFSET ?3"
        ))?;
        let rows = stmt
            .query_map(params![category_id, limit as i64, offset as i64], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn find_image_ids_by_caption(
        &self,
        caption_type: &str,
        normalized_text: &str,
    ) -> Result<Vec<String>, StoreError> {
        let lookup = self.caption_lookup_hash(normalized_text, caption_type);
        let legacy_lookup = self.legacy_caption_lookup_hash(normalized_text);
        let (captions_table, image_captions_table) = self.caption_read_tables()?;
        let images = self.images_by_id()?;
        // Newest first, so a tag's gallery pages in the order it shows.
        let sql = format!(
            "SELECT i.id
             FROM {image_captions_table} ic
             INNER JOIN {captions_table} c ON c.id = ic.caption_id
             INNER JOIN {images} ON i.id = ic.image_id
             WHERE c.lookup_hash IN (?1, ?2) AND c.type = ?3
             GROUP BY i.id
             ORDER BY i.created_at DESC, i.id DESC"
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
        self.with_link_index(|index| {
            Ok(index
                .image_captions(image_id)
                .map(|caption| LinkIndex::caption_record(caption, ""))
                .collect())
        })
    }

    /// One image's thumbnail bytes: two indexed lookups at most and one
    /// decrypt, without the link index or the page builder's thread pool.
    pub fn load_thumbnail(&self, image_id: &str) -> Result<Option<Vec<u8>>, StoreError> {
        let mut payload = self
            .conn
            .prepare_cached("SELECT codec, thumbnail FROM image_thumbnails WHERE image_id = ?1")?
            .query_row(params![image_id], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        if payload.is_none() {
            // Not migrated to schema 3 yet, or written by an older build.
            payload = self
                .conn
                .prepare_cached("SELECT thumbnail_codec, thumbnail FROM images WHERE id = ?1")?
                .query_row(params![image_id], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()?;
        }
        payload
            .map(|(codec, encrypted)| self.decrypt_payload(encrypted, codec))
            .transpose()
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
        let images = self.images_by_id()?;
        let sql = format!(
            "SELECT i.id, i.created_at, t.codec, t.thumbnail
             FROM {images}
             LEFT JOIN image_thumbnails t ON t.image_id = i.id
             WHERE i.id IN ({marks})"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows_by_id = stmt
            .query_map(
                params_from_iter(page_ids.iter().map(|id| id.as_str())),
                thumbnail_row,
            )?
            .map(|row| row.map(|row| (row.id.clone(), row)))
            .collect::<Result<HashMap<_, _>, _>>()?;
        drop(stmt);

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

    /// Every caption link; store tests check tag maintenance with it.
    #[cfg(test)]
    pub fn load_captions(&self) -> Result<Vec<CaptionRecord>, StoreError> {
        self.with_link_index(|index| {
            Ok(index
                .linked_captions()
                .into_iter()
                .flat_map(|(caption, image_ids)| {
                    image_ids
                        .into_iter()
                        .map(move |image_id| LinkIndex::caption_record(caption, image_id))
                })
                .collect())
        })
    }

    pub fn load_tag_summaries(&self) -> Result<Vec<TagSummaryRecord>, StoreError> {
        self.with_link_index(|index| {
            Ok(index
                .linked_captions()
                .into_iter()
                .map(|(caption, image_ids)| TagSummaryRecord {
                    text: caption.text.clone(),
                    caption_type: caption.caption_type.clone(),
                    image_count: image_ids.len() as u32,
                    image_ids: image_ids.into_iter().map(str::to_owned).collect(),
                })
                .collect())
        })
    }

    /// Each tag (caption text and type) with how many `visible` images it
    /// is linked to; tags without one are left out.
    pub fn load_tag_counts(
        &self,
        visible: impl Fn(&str) -> bool,
    ) -> Result<Vec<(String, String, u32)>, StoreError> {
        self.with_link_index(|index| {
            Ok(index
                .caption_counts(visible)
                .into_iter()
                .map(|(caption, count)| (caption.text.clone(), caption.caption_type.clone(), count))
                .collect())
        })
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
        let image_data = self.decrypt_payload(encrypted_image, image_codec)?;
        Ok((image_type, image_data, created_at))
    }

    /// Looks up the stored thumbnail of each `(id, created_at)` row.
    fn attach_thumbnails(&self, rows: Vec<(String, i64)>) -> Result<Vec<ThumbnailRow>, StoreError> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT codec, thumbnail FROM image_thumbnails WHERE image_id = ?1")?;
        rows.into_iter()
            .map(|(id, created_at)| {
                let payload = stmt
                    .query_row(params![id], |row| Ok((row.get(0)?, row.get(1)?)))
                    .optional()?;
                Ok(ThumbnailRow {
                    id,
                    created_at,
                    payload,
                })
            })
            .collect()
    }

    /// Fills in thumbnails still stored in `images.thumbnail`: rows a schema 3
    /// migration has not reached yet, or rows written by an older build.
    fn fill_legacy_thumbnails(&self, rows: &mut [ThumbnailRow]) -> Result<(), StoreError> {
        for row in rows.iter_mut().filter(|row| row.payload.is_none()) {
            let mut stmt = self
                .conn
                .prepare_cached("SELECT thumbnail_codec, thumbnail FROM images WHERE id = ?1")?;
            row.payload = stmt
                .query_row(params![row.id], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()?;
        }
        Ok(())
    }

    pub(super) fn build_thumbnail_page(
        &self,
        mut rows: Vec<ThumbnailRow>,
        total: usize,
        offset: usize,
    ) -> Result<ThumbnailPage, StoreError> {
        self.fill_legacy_thumbnails(&mut rows)?;
        // Decrypting thumbnails and copying ~60 captions per row is pure CPU
        // work on data already in memory, so spread it over a few threads.
        let cipher = &self.cipher;
        let pool = thumbnail_pool()?;
        let items = self.with_link_index(|index| {
            pool.install(|| {
                rows.into_par_iter()
                    .map(
                        |ThumbnailRow {
                             id,
                             created_at,
                             payload,
                         }| {
                            let (codec, encrypted) =
                                payload.ok_or(StoreError::InvalidMetadata("thumbnail missing"))?;
                            Ok(ThumbnailRecord {
                                thumbnail: decrypt_payload(cipher, encrypted, codec)?,
                                created_at,
                                captions: index
                                    .image_captions(&id)
                                    .map(|caption| LinkIndex::caption_record(caption, ""))
                                    .collect(),
                                categories: index
                                    .image_categories(&id)
                                    .map(LinkIndex::category_record)
                                    .collect(),
                                id,
                            })
                        },
                    )
                    .collect::<Result<Vec<_>, StoreError>>()
            })
        })?;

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
        let items = self.with_link_index(|index| {
            Ok(rows
                .into_iter()
                .map(|(id, created_at)| {
                    let primary_caption = index
                        .primary_caption(&id)
                        .map(|caption| caption.text.clone());
                    // Clients match summaries with a case-insensitive substring
                    // search, so precompute one lowercase blob per row.
                    let mut search_text = String::new();
                    for text in index
                        .image_captions(&id)
                        .map(|caption| &caption.lower)
                        .chain(index.image_categories(&id).map(|category| &category.lower))
                    {
                        if !search_text.is_empty() {
                            search_text.push('\n');
                        }
                        search_text.push_str(text);
                    }
                    ThumbnailSummaryRecord {
                        created_at,
                        primary_caption,
                        search_text,
                        categories: index
                            .image_categories(&id)
                            .map(LinkIndex::category_record)
                            .collect(),
                        id,
                    }
                })
                .collect::<Vec<_>>())
        })?;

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

    /// `images` for lookups by id that read only `id` and `created_at`. The
    /// planner prefers the primary key index, whose table rows keep
    /// `created_at` behind the image blob's ~24 overflow pages, so schema 3
    /// vaults (which always have it) are pinned to the covering index.
    pub(super) fn images_by_id(&self) -> Result<&'static str, StoreError> {
        Ok(if self.schema_version()? >= CURRENT_SCHEMA_VERSION {
            "images i INDEXED BY idx_images_id_created_at"
        } else {
            "images i"
        })
    }

    pub(super) fn caption_read_tables(&self) -> Result<(&'static str, &'static str), StoreError> {
        if self.schema_version()? < V2_SCHEMA_VERSION {
            Ok(("captions", "image_captions"))
        } else {
            Ok(("v2_captions", "v2_image_captions"))
        }
    }
}
