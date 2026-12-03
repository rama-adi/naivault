//! Gallery reads: summaries, captions, categories, tags, payloads.

use std::collections::HashMap;

use nvlhd::{CachedCollection, CachedTag, Query, ReadCache, Sort};

use crate::error::StoreError;
use crate::records::{
    CaptionRecord, CategoryRecord, CompactThumbnailPage, CompactThumbnailRow, TagSummaryRecord,
    ThumbnailSummaryCategoryMode, ThumbnailSummaryFilter, ThumbnailSummaryPage,
    ThumbnailSummaryRecord, ThumbnailSummarySort,
};
use crate::vault::{IMAGE_STREAM, Result, THUMB_STREAM, Vault};

pub const MAX_THUMBNAIL_PAGE_SIZE: usize = 1000;

fn caption_record(tag: &CachedTag, image_id: &str) -> CaptionRecord {
    CaptionRecord {
        id: tag.id.clone(),
        image_id: image_id.to_owned(),
        text: tag.text.clone(),
        caption_type: tag.namespace.clone(),
        created_at: tag.created_at,
    }
}

fn category_record(collection: &CachedCollection) -> CategoryRecord {
    CategoryRecord {
        id: collection.id.clone(),
        title: collection.title.clone(),
        created_at: collection.created_at,
        image_count: None,
    }
}

/// The caption a gallery row is titled by: its first generic caption,
/// else its first caption.
fn primary_caption<'a>(cache: &'a ReadCache, image_id: &str) -> Option<&'a CachedTag> {
    let mut first = None;
    for tag in cache.object_tags(image_id) {
        if tag.namespace == "generic" {
            return Some(tag);
        }
        if first.is_none() {
            first = Some(tag);
        }
    }
    first
}

fn sort_rows_by_caption(
    cache: &ReadCache,
    rows: Vec<(String, i64)>,
    asc: bool,
) -> Vec<(String, i64)> {
    // Lowercase first approximates the client's locale collation; a missing
    // caption sorts as "". Both sorts are stable.
    let mut keyed = rows
        .into_iter()
        .map(|row| {
            let key = primary_caption(cache, &row.0)
                .map_or(("", ""), |tag| (tag.lower.as_str(), tag.text.as_str()));
            (key, row)
        })
        .collect::<Vec<_>>();
    if asc {
        keyed.sort_by(|left, right| left.0.cmp(&right.0));
    } else {
        keyed.sort_by(|left, right| right.0.cmp(&left.0));
    }
    keyed.into_iter().map(|(_, row)| row).collect()
}

fn build_summary_page_from_cache(
    cache: &ReadCache,
    rows: Vec<(String, i64)>,
    total: usize,
    offset: usize,
) -> ThumbnailSummaryPage {
    let items = rows
        .into_iter()
        .map(|(id, created_at)| {
            let (tags, collections) = cache.object_links(&id);
            let mut search_len = 0_usize;
            for tag in tags.clone() {
                search_len += tag.lower.len() + 1;
            }
            for collection in collections.clone() {
                search_len += collection.lower.len() + 1;
            }
            let mut first_tag: Option<&str> = None;
            let mut first_generic: Option<&str> = None;
            let mut search_text = String::with_capacity(search_len.saturating_sub(1));
            for tag in tags {
                if first_tag.is_none() {
                    first_tag = Some(tag.text.as_str());
                }
                if first_generic.is_none() && tag.namespace == "generic" {
                    first_generic = Some(tag.text.as_str());
                }
                if !search_text.is_empty() {
                    search_text.push('\n');
                }
                search_text.push_str(&tag.lower);
            }
            let primary_caption = first_generic.or(first_tag).map(str::to_owned);
            let mut categories = Vec::new();
            for collection in collections {
                if !search_text.is_empty() {
                    search_text.push('\n');
                }
                search_text.push_str(&collection.lower);
                categories.push(category_record(collection));
            }
            ThumbnailSummaryRecord {
                created_at,
                primary_caption,
                search_text,
                categories,
                id,
            }
        })
        .collect::<Vec<_>>();
    let next_offset = (offset + items.len() < total).then_some(offset + items.len());
    ThumbnailSummaryPage {
        items,
        total,
        next_offset,
    }
}

fn build_compact_page_from_cache(
    cache: &ReadCache,
    rows: Vec<(String, i64)>,
    total: usize,
    offset: usize,
) -> CompactThumbnailPage {
    let mut cat_map: HashMap<&str, u32> = HashMap::new();
    let mut categories: Vec<(String, String)> = Vec::new();
    let mut items: Vec<CompactThumbnailRow> = Vec::with_capacity(rows.len());

    for (id, created_at) in rows {
        let (tags, collections) = cache.object_links(&id);
        let mut search_len = 0_usize;
        for tag in tags.clone() {
            search_len += tag.lower.len() + 1;
        }
        let mut col_count = 0_usize;
        for collection in collections.clone() {
            search_len += collection.lower.len() + 1;
            col_count += 1;
        }
        let mut first_tag: Option<&str> = None;
        let mut first_generic: Option<&str> = None;
        let mut search_text = String::with_capacity(search_len.saturating_sub(1));
        for tag in tags {
            if first_tag.is_none() {
                first_tag = Some(tag.text.as_str());
            }
            if first_generic.is_none() && tag.namespace == "generic" {
                first_generic = Some(tag.text.as_str());
            }
            if !search_text.is_empty() {
                search_text.push('\n');
            }
            search_text.push_str(&tag.lower);
        }
        let primary_caption = first_generic.or(first_tag).map(str::to_owned);
        let mut category_indices = Vec::with_capacity(col_count);
        for collection in collections {
            if !search_text.is_empty() {
                search_text.push('\n');
            }
            search_text.push_str(&collection.lower);
            let idx = match cat_map.get(collection.id.as_str()) {
                Some(&idx) => idx,
                None => {
                    let idx = categories.len() as u32;
                    cat_map.insert(collection.id.as_str(), idx);
                    categories.push((collection.id.clone(), collection.title.clone()));
                    idx
                }
            };
            category_indices.push(idx);
        }
        items.push((
            id,
            created_at,
            primary_caption,
            search_text,
            category_indices,
        ));
    }

    let next_offset = (offset + items.len() < total).then_some(offset + items.len());
    CompactThumbnailPage {
        items,
        total,
        next_offset,
        categories,
    }
}

impl Vault {
    fn build_query<'a>(
        &'a self,
        filter: &'a ThumbnailSummaryFilter,
        category_id: Option<&'a str>,
    ) -> Query<'a> {
        let mut query = self.c.query().sort(match filter.sort {
            ThumbnailSummarySort::Oldest => Sort::Oldest,
            // Caption sorts keep the newest order for ties.
            _ => Sort::Newest,
        });
        if let Some(min) = filter.min_created_at {
            query = query.created_after(min);
        }
        query = match filter.category_mode {
            ThumbnailSummaryCategoryMode::Any => query,
            ThumbnailSummaryCategoryMode::Categorized => query.in_any_collection(),
            ThumbnailSummaryCategoryMode::Uncategorized => query.in_no_collection(),
            ThumbnailSummaryCategoryMode::SelectedAny => {
                query.collections_any(&filter.category_ids)
            }
            ThumbnailSummaryCategoryMode::SelectedAll => {
                query.collections_all(&filter.category_ids)
            }
        };
        if let Some(category_id) = category_id {
            query = query.within(category_id);
        }
        if let Some(caption) = filter.caption.as_ref() {
            query = query.tag(&caption.caption_type, &caption.text);
        }
        if let Some(search) = filter.search.as_deref() {
            query = query.text(search);
        }
        query
    }

    fn load_objects_by_ids(
        &self,
        image_ids: &[String],
        offset: usize,
        limit: usize,
    ) -> Result<Vec<(String, i64)>> {
        let slice = image_ids.get(offset..).unwrap_or(&[]);
        let take = slice.len().min(limit);
        if take == 0 {
            return Ok(Vec::new());
        }
        let mut stmt = self
            .c
            .prepare_raw_query("SELECT created_at FROM nvlhd_objects WHERE id = ?1")?;
        let mut rows = Vec::with_capacity(take);
        for id in &slice[..take] {
            let found = stmt.query([id.as_str()], |row| row.get::<_, i64>(0))?;
            if let Some(&created_at) = found.first() {
                rows.push((id.clone(), created_at));
            }
        }
        Ok(rows)
    }

    /// Summaries for exactly these images, in the order given (missing ids
    /// are skipped).
    pub fn load_thumbnail_summary_by_ids(
        &self,
        image_ids: &[String],
        limit: usize,
        offset: usize,
    ) -> Result<ThumbnailSummaryPage> {
        let limit = limit.clamp(1, MAX_THUMBNAIL_PAGE_SIZE);
        let rows = self.load_objects_by_ids(image_ids, offset, limit)?;
        Ok(self
            .c
            .with_cache(|cache| Ok(build_summary_page_from_cache(cache, rows, image_ids.len(), offset)))?)
    }

    /// Wire-compact summaries for exactly these images, in the order given.
    pub fn load_compact_thumbnail_summary_by_ids(
        &self,
        image_ids: &[String],
        limit: usize,
        offset: usize,
    ) -> Result<CompactThumbnailPage> {
        let limit = limit.clamp(1, MAX_THUMBNAIL_PAGE_SIZE);
        let rows = self.load_objects_by_ids(image_ids, offset, limit)?;
        Ok(self
            .c
            .with_cache(|cache| Ok(build_compact_page_from_cache(cache, rows, image_ids.len(), offset)))?)
    }

    pub fn load_filtered_thumbnail_summary(
        &self,
        filter: &ThumbnailSummaryFilter,
        limit: usize,
        offset: usize,
        category_id: Option<&str>,
    ) -> Result<ThumbnailSummaryPage> {
        let limit = limit.clamp(1, MAX_THUMBNAIL_PAGE_SIZE);
        let query = self.build_query(filter, category_id);
        let caption_sort = matches!(
            filter.sort,
            ThumbnailSummarySort::CaptionAsc | ThumbnailSummarySort::CaptionDesc
        );
        if !caption_sort {
            let page = query.page(offset, limit)?;
            return Ok(self.c.with_cache(|cache| {
                Ok(build_summary_page_from_cache(
                    cache,
                    page.rows,
                    page.total,
                    offset,
                ))
            })?);
        }
        let rows = query.all()?;
        let asc = filter.sort == ThumbnailSummarySort::CaptionAsc;
        Ok(self.c.with_cache(|cache| {
            let sorted = sort_rows_by_caption(cache, rows, asc);
            let total = sorted.len();
            let page = sorted.into_iter().skip(offset).take(limit).collect();
            Ok(build_summary_page_from_cache(cache, page, total, offset))
        })?)
    }

    /// Wire-compact filtered gallery page: deduplicates tags and categories
    /// once per page in a single `ReadCache` pass.
    pub fn load_compact_thumbnail_summary(
        &self,
        filter: &ThumbnailSummaryFilter,
        limit: usize,
        offset: usize,
        category_id: Option<&str>,
    ) -> Result<CompactThumbnailPage> {
        let limit = limit.clamp(1, MAX_THUMBNAIL_PAGE_SIZE);
        let query = self.build_query(filter, category_id);
        let caption_sort = matches!(
            filter.sort,
            ThumbnailSummarySort::CaptionAsc | ThumbnailSummarySort::CaptionDesc
        );
        if !caption_sort {
            let page = query.page(offset, limit)?;
            return Ok(self.c.with_cache(|cache| {
                Ok(build_compact_page_from_cache(
                    cache,
                    page.rows,
                    page.total,
                    offset,
                ))
            })?);
        }
        let rows = query.all()?;
        let asc = filter.sort == ThumbnailSummarySort::CaptionAsc;
        Ok(self.c.with_cache(|cache| {
            let sorted = sort_rows_by_caption(cache, rows, asc);
            let total = sorted.len();
            let page = sorted.into_iter().skip(offset).take(limit).collect();
            Ok(build_compact_page_from_cache(cache, page, total, offset))
        })?)
    }

    /// Images with the caption `(type, text)`, newest first.
    pub fn find_image_ids_by_caption(
        &self,
        caption_type: &str,
        normalized_text: &str,
    ) -> Result<Vec<String>> {
        Ok(self
            .c
            .query()
            .tag(caption_type, normalized_text)
            .all()?
            .into_iter()
            .map(|(id, _)| id)
            .collect())
    }

    /// One image's captions in tag order (type ASC, newest first).
    pub fn load_image_captions(&self, image_id: &str) -> Result<Vec<CaptionRecord>> {
        Ok(self.c.with_cache(|cache| {
            Ok(cache
                .object_tags(image_id)
                .map(|tag| caption_record(tag, ""))
                .collect())
        })?)
    }

    /// Every caption link; tests check tag maintenance with it.
    pub fn load_captions(&self) -> Result<Vec<CaptionRecord>> {
        Ok(self.c.with_cache(|cache| {
            Ok(cache
                .linked_tags()
                .into_iter()
                .flat_map(|(tag, ids)| ids.into_iter().map(move |id| caption_record(tag, id)))
                .collect())
        })?)
    }

    pub fn load_thumbnail(&self, image_id: &str) -> Result<Option<Vec<u8>>> {
        match self.c.read_stream(image_id, THUMB_STREAM) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(nvlhd::Error::NotFound(_)) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// `(mime type, bytes, created_at)` of the full image.
    pub fn load_full_image_bytes(&self, image_id: &str) -> Result<(String, Vec<u8>, i64)> {
        let object = self
            .c
            .object(image_id)?
            .ok_or(StoreError::NotFound("image"))?;
        let bytes = self.c.read_stream(image_id, IMAGE_STREAM)?;
        Ok((object.kind, bytes, object.created_at))
    }

    pub fn load_categories(&self) -> Result<Vec<CategoryRecord>> {
        Ok(self
            .c
            .collections()?
            .into_iter()
            .map(|collection| CategoryRecord {
                id: collection.id,
                title: collection.title,
                created_at: collection.created_at,
                image_count: Some(collection.object_count as u32),
            })
            .collect())
    }

    pub fn load_tag_summaries(&self) -> Result<Vec<TagSummaryRecord>> {
        Ok(self.c.with_cache(|cache| {
            Ok(cache
                .linked_tags()
                .into_iter()
                .map(|(tag, ids)| TagSummaryRecord {
                    text: tag.text.clone(),
                    caption_type: tag.namespace.clone(),
                    image_count: ids.len() as u32,
                    image_ids: ids.into_iter().map(str::to_owned).collect(),
                })
                .collect())
        })?)
    }

    /// Each tag (text, type) with how many `visible` images it is linked
    /// to; tags without one are left out.
    pub fn load_tag_counts(
        &self,
        visible: impl Fn(&str) -> bool,
    ) -> Result<Vec<(String, String, u32)>> {
        Ok(self.c.with_cache(|cache| {
            Ok(cache
                .tag_counts(visible)
                .into_iter()
                .map(|(tag, count)| (tag.text.clone(), tag.namespace.clone(), count))
                .collect())
        })?)
    }

    /// Every image id with its creation time, newest first.
    pub fn image_ids(&self) -> Result<Vec<(String, i64)>> {
        Ok(self.c.query().all()?)
    }

    pub fn image_count(&self) -> Result<u64> {
        Ok(self.c.object_count()?)
    }

    /// Category ids of one image.
    pub fn image_category_ids(&self, image_id: &str) -> Result<Vec<String>> {
        Ok(self.c.object_collection_ids(image_id)?)
    }

    /// Number of images per category id.
    pub fn category_counts(&self) -> Result<HashMap<String, u32>> {
        Ok(self
            .c
            .collections()?
            .into_iter()
            .map(|collection| (collection.id, collection.object_count as u32))
            .collect())
    }
}
