//! Decrypted, in-memory view of every image's caption and category links.
//!
//! Each gallery request needs the plaintext captions and categories of its
//! rows, and the UI refetches the whole gallery after every change. Rebuilding
//! that from SQL per request (join, DISTINCT, sort, decrypt) dominated request
//! time, so the store keeps it here instead. The index is built lazily on the
//! first read, patched by this store's own mutations, and dropped when another
//! connection commits (`PRAGMA data_version`) or a maintenance operation
//! rewrites the tag tables.

use super::*;
use std::cmp::Reverse;

pub(super) struct IndexedCaption {
    pub(super) id: String,
    pub(super) text: String,
    /// Lowercase `text`, precomputed for summary search blobs.
    pub(super) lower: String,
    pub(super) caption_type: String,
    pub(super) created_at: i64,
    rowid: i64,
}

pub(super) struct IndexedCategory {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) lower: String,
    pub(super) created_at: i64,
    rowid: i64,
}

#[derive(Default)]
struct ImageLinks {
    /// Slots into `captions`, ordered like the SQL reads were:
    /// type ASC, created_at DESC, rowid DESC, without duplicates.
    captions: Vec<u32>,
    /// Slots into `categories`: created_at DESC, rowid DESC.
    categories: Vec<u32>,
}

/// The order captions are read in everywhere: type ASC, created_at DESC,
/// rowid DESC. Rowids are unique, so this is a total order.
fn caption_order(caption: &IndexedCaption) -> (&str, Reverse<i64>, Reverse<i64>) {
    (
        caption.caption_type.as_str(),
        Reverse(caption.created_at),
        Reverse(caption.rowid),
    )
}

impl ImageLinks {
    fn sort(&mut self, captions: &[IndexedCaption], categories: &[IndexedCategory]) {
        self.captions
            .sort_unstable_by_key(|&slot| caption_order(&captions[slot as usize]));
        self.captions.dedup();
        self.sort_categories(categories);
    }

    fn sort_categories(&mut self, categories: &[IndexedCategory]) {
        self.categories.sort_unstable_by_key(|&slot| {
            let category = &categories[slot as usize];
            (Reverse(category.created_at), Reverse(category.rowid))
        });
        self.categories.dedup();
    }
}

pub(super) struct LinkIndex {
    data_version: i64,
    captions: Vec<IndexedCaption>,
    caption_slots: HashMap<String, u32>,
    categories: Vec<IndexedCategory>,
    category_slots: HashMap<String, u32>,
    images: HashMap<String, ImageLinks>,
}

impl LinkIndex {
    fn load(store: &VaultStore, data_version: i64) -> Result<Self, StoreError> {
        let (captions_table, image_captions_table) = store.caption_read_tables()?;
        let mut index = Self {
            data_version,
            captions: Vec::new(),
            caption_slots: HashMap::new(),
            categories: Vec::new(),
            category_slots: HashMap::new(),
            images: HashMap::new(),
        };

        let mut stmt = store.conn.prepare(&format!(
            "SELECT rowid, id, text, type, created_at FROM {captions_table}"
        ))?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            index.push_caption(store, row)?;
        }
        drop(rows);
        drop(stmt);

        let mut stmt = store
            .conn
            .prepare("SELECT rowid, id, title, created_at FROM categories")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            index.push_category(store, row)?;
        }
        drop(rows);
        drop(stmt);

        let mut stmt = store.conn.prepare(&format!(
            "SELECT image_id, caption_id FROM {image_captions_table} ORDER BY image_id"
        ))?;
        let mut rows = stmt.query([])?;
        let mut current: Option<(String, ImageLinks)> = None;
        while let Some(row) = rows.next()? {
            let image_id = str_at(row, 0)?;
            let Some(&slot) = index.caption_slots.get(str_at(row, 1)?) else {
                continue;
            };
            match &mut current {
                Some((id, links)) if id == image_id => links.captions.push(slot),
                _ => {
                    if let Some((id, links)) = current.take() {
                        index.images.insert(id, links);
                    }
                    current = Some((
                        image_id.to_owned(),
                        ImageLinks {
                            captions: vec![slot],
                            categories: Vec::new(),
                        },
                    ));
                }
            }
        }
        if let Some((id, links)) = current {
            index.images.insert(id, links);
        }
        drop(rows);
        drop(stmt);

        let mut stmt = store
            .conn
            .prepare("SELECT image_id, category_id FROM category_images")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let Some(&slot) = index.category_slots.get(str_at(row, 1)?) else {
                continue;
            };
            let image_id = str_at(row, 0)?;
            match index.images.get_mut(image_id) {
                Some(links) => links.categories.push(slot),
                None => {
                    index.images.insert(
                        image_id.to_owned(),
                        ImageLinks {
                            captions: Vec::new(),
                            categories: vec![slot],
                        },
                    );
                }
            }
        }
        drop(rows);
        drop(stmt);

        // Comparing the full key for each image's ~60 links dominated the
        // build; ranking every caption once leaves plain integer sorts.
        let mut order = (0..index.captions.len() as u32).collect::<Vec<_>>();
        order.sort_unstable_by_key(|&slot| caption_order(&index.captions[slot as usize]));
        let mut rank = vec![0_u32; order.len()];
        for (position, slot) in order.into_iter().enumerate() {
            rank[slot as usize] = position as u32;
        }
        for links in index.images.values_mut() {
            links
                .captions
                .sort_unstable_by_key(|&slot| rank[slot as usize]);
            links.captions.dedup();
            links.sort_categories(&index.categories);
        }
        Ok(index)
    }

    /// Row shape: rowid, id, encrypted text, type, created_at.
    fn push_caption(
        &mut self,
        store: &VaultStore,
        row: &rusqlite::Row<'_>,
    ) -> Result<u32, StoreError> {
        let id: String = row.get(1)?;
        if let Some(&slot) = self.caption_slots.get(&id) {
            return Ok(slot);
        }
        let text = store.decrypt_string(blob_at(row, 2)?)?;
        let slot = self.captions.len() as u32;
        self.caption_slots.insert(id.clone(), slot);
        self.captions.push(IndexedCaption {
            id,
            lower: text.to_lowercase(),
            text,
            caption_type: row.get(3)?,
            created_at: row.get(4)?,
            rowid: row.get(0)?,
        });
        Ok(slot)
    }

    /// Row shape: rowid, id, encrypted title, created_at.
    fn push_category(
        &mut self,
        store: &VaultStore,
        row: &rusqlite::Row<'_>,
    ) -> Result<u32, StoreError> {
        let id: String = row.get(1)?;
        if let Some(&slot) = self.category_slots.get(&id) {
            return Ok(slot);
        }
        let title = store.decrypt_string(blob_at(row, 2)?)?;
        let slot = self.categories.len() as u32;
        self.category_slots.insert(id.clone(), slot);
        self.categories.push(IndexedCategory {
            id,
            lower: title.to_lowercase(),
            title,
            created_at: row.get(3)?,
            rowid: row.get(0)?,
        });
        Ok(slot)
    }

    /// Re-reads one image's caption and category links after this
    /// connection changed them.
    pub(super) fn refresh_image(
        &mut self,
        store: &VaultStore,
        image_id: &str,
    ) -> Result<(), StoreError> {
        let (captions_table, image_captions_table) = store.caption_read_tables()?;
        let mut captions = Vec::new();
        let mut stmt = store.conn.prepare_cached(&format!(
            "SELECT c.rowid, c.id, c.text, c.type, c.created_at
             FROM {image_captions_table} ic
             INNER JOIN {captions_table} c ON c.id = ic.caption_id
             WHERE ic.image_id = ?1"
        ))?;
        let mut rows = stmt.query(params![image_id])?;
        while let Some(row) = rows.next()? {
            captions.push(self.push_caption(store, row)?);
        }
        drop(rows);
        drop(stmt);
        self.images.entry(image_id.to_owned()).or_default().captions = captions;
        self.refresh_image_categories(store, image_id)
    }

    /// Re-reads one image's category links after this connection changed them.
    pub(super) fn refresh_image_categories(
        &mut self,
        store: &VaultStore,
        image_id: &str,
    ) -> Result<(), StoreError> {
        let mut categories = Vec::new();
        let mut stmt = store.conn.prepare_cached(
            "SELECT cat.rowid, cat.id, cat.title, cat.created_at
             FROM category_images ci
             INNER JOIN categories cat ON cat.id = ci.category_id
             WHERE ci.image_id = ?1",
        )?;
        let mut rows = stmt.query(params![image_id])?;
        while let Some(row) = rows.next()? {
            categories.push(self.push_category(store, row)?);
        }
        drop(rows);
        drop(stmt);

        let links = self.images.entry(image_id.to_owned()).or_default();
        links.categories = categories;
        if links.captions.is_empty() && links.categories.is_empty() {
            self.images.remove(image_id);
        } else {
            links.sort(&self.captions, &self.categories);
        }
        Ok(())
    }

    /// Approximate heap footprint in bytes: string and vector capacities plus
    /// hash map buckets (key, value and one control byte each).
    #[cfg(test)]
    pub(super) fn approx_heap_bytes(&self) -> usize {
        use std::mem::size_of;
        fn map_bytes<V>(map: &HashMap<String, V>) -> usize {
            map.capacity() * (size_of::<String>() + size_of::<V>() + 1)
                + map.keys().map(String::capacity).sum::<usize>()
        }
        let captions = self.captions.capacity() * size_of::<IndexedCaption>()
            + self
                .captions
                .iter()
                .map(|c| {
                    c.id.capacity()
                        + c.text.capacity()
                        + c.lower.capacity()
                        + c.caption_type.capacity()
                })
                .sum::<usize>();
        let categories = self.categories.capacity() * size_of::<IndexedCategory>()
            + self
                .categories
                .iter()
                .map(|c| c.id.capacity() + c.title.capacity() + c.lower.capacity())
                .sum::<usize>();
        let links = self
            .images
            .values()
            .map(|links| {
                (links.captions.capacity() + links.categories.capacity()) * size_of::<u32>()
            })
            .sum::<usize>();
        captions
            + categories
            + links
            + map_bytes(&self.caption_slots)
            + map_bytes(&self.category_slots)
            + map_bytes(&self.images)
    }

    #[cfg(test)]
    pub(super) fn counts(&self) -> (usize, usize, usize) {
        let links = self.images.values().map(|links| links.captions.len()).sum();
        (self.captions.len(), self.images.len(), links)
    }

    pub(super) fn forget_image(&mut self, image_id: &str) {
        self.images.remove(image_id);
    }

    pub(super) fn forget_category(&mut self, category_id: &str) {
        let Some(&slot) = self.category_slots.get(category_id) else {
            return;
        };
        for links in self.images.values_mut() {
            links.categories.retain(|&linked| linked != slot);
        }
    }

    pub(super) fn image_captions(&self, image_id: &str) -> impl Iterator<Item = &IndexedCaption> {
        self.images
            .get(image_id)
            .map(|links| links.captions.as_slice())
            .unwrap_or_default()
            .iter()
            .map(|&slot| &self.captions[slot as usize])
    }

    pub(super) fn image_categories(
        &self,
        image_id: &str,
    ) -> impl Iterator<Item = &IndexedCategory> {
        self.images
            .get(image_id)
            .map(|links| links.categories.as_slice())
            .unwrap_or_default()
            .iter()
            .map(|&slot| &self.categories[slot as usize])
    }

    /// The caption a gallery row is titled by: its first generic caption,
    /// else its first caption.
    pub(super) fn primary_caption(&self, image_id: &str) -> Option<&IndexedCaption> {
        self.image_captions(image_id)
            .find(|caption| caption.caption_type == "generic")
            .or_else(|| self.image_captions(image_id).next())
    }

    /// Whether any caption or category title of the image contains `query`,
    /// which must already be lowercase. For a query without a newline this
    /// is the clients' old match against all of them joined by newlines.
    pub(super) fn matches_search(&self, image_id: &str, query: &str) -> bool {
        self.image_captions(image_id)
            .any(|caption| caption.lower.contains(query))
            || self
                .image_categories(image_id)
                .any(|category| category.lower.contains(query))
    }

    /// Every caption linked to at least one `visible` image, with how many
    /// such images it has, in tag order: type ASC, created_at DESC, rowid DESC.
    pub(super) fn caption_counts(
        &self,
        visible: impl Fn(&str) -> bool,
    ) -> Vec<(&IndexedCaption, u32)> {
        let mut counts = vec![0_u32; self.captions.len()];
        for (image_id, links) in &self.images {
            if visible(image_id) {
                for &slot in &links.captions {
                    counts[slot as usize] += 1;
                }
            }
        }
        let mut linked = counts
            .into_iter()
            .enumerate()
            .filter(|&(_, count)| count > 0)
            .map(|(slot, count)| (&self.captions[slot], count))
            .collect::<Vec<_>>();
        linked.sort_unstable_by_key(|(caption, _)| caption_order(caption));
        linked
    }

    /// Every linked caption with its distinct image IDs (ascending), in the
    /// tag order the SQL reads used: type ASC, created_at DESC, rowid DESC.
    pub(super) fn linked_captions(&self) -> Vec<(&IndexedCaption, Vec<&str>)> {
        let mut image_ids = self.images.keys().map(String::as_str).collect::<Vec<_>>();
        image_ids.sort_unstable();
        let mut images_by_slot = vec![Vec::new(); self.captions.len()];
        for image_id in image_ids {
            for &slot in &self.images[image_id].captions {
                images_by_slot[slot as usize].push(image_id);
            }
        }
        let mut linked = images_by_slot
            .into_iter()
            .enumerate()
            .filter(|(_, images)| !images.is_empty())
            .map(|(slot, images)| (&self.captions[slot], images))
            .collect::<Vec<_>>();
        linked.sort_unstable_by_key(|(caption, _)| caption_order(caption));
        linked
    }

    pub(super) fn caption_record(caption: &IndexedCaption, image_id: &str) -> CaptionRecord {
        CaptionRecord {
            id: caption.id.clone(),
            image_id: image_id.to_owned(),
            text: caption.text.clone(),
            caption_type: caption.caption_type.clone(),
            created_at: caption.created_at,
        }
    }

    pub(super) fn category_record(category: &IndexedCategory) -> CategoryRecord {
        CategoryRecord {
            id: category.id.clone(),
            title: category.title.clone(),
            created_at: category.created_at,
            image_count: None,
        }
    }
}

/// Borrows a TEXT column without allocating.
fn str_at<'row>(row: &'row rusqlite::Row<'_>, idx: usize) -> Result<&'row str, StoreError> {
    row.get_ref(idx)?
        .as_str()
        .map_err(|_| StoreError::InvalidMetadata("link index text column"))
}

/// Borrows a BLOB column without allocating.
fn blob_at<'row>(row: &'row rusqlite::Row<'_>, idx: usize) -> Result<&'row [u8], StoreError> {
    row.get_ref(idx)?
        .as_blob()
        .map_err(|_| StoreError::InvalidMetadata("link index blob column"))
}

impl VaultStore {
    fn data_version(&self) -> Result<i64, StoreError> {
        Ok(self
            .conn
            .prepare_cached("PRAGMA data_version")?
            .query_row([], |row| row.get(0))?)
    }

    /// Runs `read` against a fresh link index, loading it if needed.
    pub(super) fn with_link_index<T>(
        &self,
        read: impl FnOnce(&LinkIndex) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let data_version = self.data_version()?;
        let mut slot = self.link_index.borrow_mut();
        let index = match slot.take() {
            Some(index) if index.data_version == data_version => index,
            _ => LinkIndex::load(self, data_version)?,
        };
        read(slot.insert(index))
    }

    /// Runs a link mutation with the index detached, so a failure part-way
    /// leaves no stale index behind, then lets `patch` bring the index up to
    /// date once the mutation has succeeded.
    pub(super) fn mutate_links<T>(
        &self,
        mutate: impl FnOnce() -> Result<T, StoreError>,
        patch: impl FnOnce(&mut LinkIndex, &Self, &T) -> Result<(), StoreError>,
    ) -> Result<T, StoreError> {
        let detached = self.link_index.take();
        let out = mutate()?;
        if let Some(mut index) = detached {
            patch(&mut index, self, &out)?;
            self.link_index.replace(Some(index));
        }
        Ok(out)
    }

    /// Drops the index; the next read rebuilds it from the database.
    pub(super) fn invalidate_link_index(&self) {
        self.link_index.take();
    }
}
