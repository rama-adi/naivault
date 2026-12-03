//! Gallery reads: summaries, captions, categories, tags, payloads.

use std::collections::HashMap;

use nvlhd::{CachedCollection, CachedTag, ReadCache, Sort};

use crate::error::StoreError;
use crate::records::{
    CaptionRecord, CategoryRecord, TagSummaryRecord, ThumbnailSummaryCategoryMode,
    ThumbnailSummaryFilter, ThumbnailSummaryPage, ThumbnailSummaryRecord, ThumbnailSummarySort,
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
    cache
        .object_tags(image_id)
        .find(|tag| tag.namespace == "generic")
        .or_else(|| cache.object_tags(image_id).next())
}

impl Vault {
    /// Summaries for exactly these images, in the order given (missing ids
    /// are skipped).
    pub fn load_thumbnail_summary_by_ids(
        &self,
        image_ids: &[String],
        limit: usize,
        offset: usize,
    ) -> Result<ThumbnailSummaryPage> {
        let limit = limit.clamp(1, MAX_THUMBNAIL_PAGE_SIZE);
        let total = image_ids.len();
        let mut rows = Vec::new();
        for id in image_ids.iter().skip(offset).take(limit) {
            if let Some(object) = self.c.object(id)? {
                rows.push((object.id, object.created_at));
            }
        }
        self.build_summary_page(rows, total, offset)
    }

    pub fn load_filtered_thumbnail_summary(
        &self,
        filter: &ThumbnailSummaryFilter,
        limit: usize,
        offset: usize,
        category_id: Option<&str>,
    ) -> Result<ThumbnailSummaryPage> {
        let limit = limit.clamp(1, MAX_THUMBNAIL_PAGE_SIZE);
        if filter.caption_type.is_some() != filter.caption_text.is_some() {
            return Err(StoreError::InvalidMetadata(
                "caption type and text must be provided together",
            ));
        }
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
        if let (Some(caption_type), Some(caption_text)) = (
            filter.caption_type.as_deref(),
            filter.caption_text.as_deref(),
        ) {
            query = query.tag(caption_type, caption_text);
        }
        if let Some(search) = filter.search.as_deref() {
            query = query.text(search);
        }
        let caption_sort = matches!(
            filter.sort,
            ThumbnailSummarySort::CaptionAsc | ThumbnailSummarySort::CaptionDesc
        );
        if !caption_sort {
            let page = query.page(offset, limit)?;
            return self.build_summary_page(page.rows, page.total, offset);
        }
        let rows = query.all()?;
        let rows = self.c.with_cache(|cache| {
            // Lowercase first approximates the client's locale collation; a
            // missing caption sorts as "". Both sorts are stable.
            let mut keyed = rows
                .into_iter()
                .map(|row| {
                    let key = primary_caption(cache, &row.0)
                        .map_or(("", ""), |tag| (tag.lower.as_str(), tag.text.as_str()));
                    (key, row)
                })
                .collect::<Vec<_>>();
            if filter.sort == ThumbnailSummarySort::CaptionAsc {
                keyed.sort_by(|left, right| left.0.cmp(&right.0));
            } else {
                keyed.sort_by(|left, right| right.0.cmp(&left.0));
            }
            Ok(keyed.into_iter().map(|(_, row)| row).collect::<Vec<_>>())
        })?;
        let total = rows.len();
        let page = rows.into_iter().skip(offset).take(limit).collect();
        self.build_summary_page(page, total, offset)
    }

    fn build_summary_page(
        &self,
        rows: Vec<(String, i64)>,
        total: usize,
        offset: usize,
    ) -> Result<ThumbnailSummaryPage> {
        let items = self.c.with_cache(|cache| {
            Ok(rows
                .into_iter()
                .map(|(id, created_at)| {
                    let mut first_tag: Option<&str> = None;
                    let mut first_generic: Option<&str> = None;
                    // Clients filter with a case-insensitive substring search,
                    // so precompute one lowercase blob per row in a single pass.
                    let mut search_text = String::new();
                    for tag in cache.object_tags(&id) {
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
                    for collection in cache.object_collections(&id) {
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
                .collect::<Vec<_>>())
        })?;
        let next_offset = (offset + items.len() < total).then_some(offset + items.len());
        Ok(ThumbnailSummaryPage {
            items,
            total,
            next_offset,
        })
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
