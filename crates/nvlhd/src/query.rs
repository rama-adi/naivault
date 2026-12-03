//! The query builder and the in-memory read cache of tag and collection
//! links that substring search and per-row tag lists are answered from.
//!
//! [`ReadCache`] uses a structure-of-arrays / compressed-sparse-row layout:
//! - All object->tag and object->collection link slots live in two flat
//!   `Vec<u32>` arenas instead of two heap-allocated `Vec`s per object.
//! - Lowercase tag texts and collection titles are packed contiguously into
//!   two string arenas so substring search scans sequential memory with zero
//!   pointer chasing and records matches in compact `u64` bitsets.
//! - Objects are indexed by integer `oid` (dense array when `oid`s are
//!   compact) so text-filtered queries discard non-matching SQLite rows
//!   before materializing or hashing any `String` object id.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::ops::Range;

use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};

use crate::container::Container;
use crate::error::{Error, Result};
use crate::model::normalize;

#[derive(Debug, Clone)]
pub struct CachedTag {
    pub id: String,
    pub namespace: String,
    pub text: String,
    /// Lowercase `text`.
    pub lower: String,
    pub created_at: i64,
    key: i64,
}

#[derive(Debug, Clone)]
pub struct CachedCollection {
    pub id: String,
    pub title: String,
    pub lower: String,
    pub created_at: i64,
    key: i64,
}

/// Contiguous slice `[start .. start + len)` inside a flat arena.
#[derive(Debug, Clone, Copy, Default)]
struct Span {
    start: u32,
    len: u32,
}

impl Span {
    fn from_bounds(start: usize, len: usize) -> Self {
        Self {
            start: start as u32,
            len: len as u32,
        }
    }

    fn range(self) -> Range<usize> {
        let start = self.start as usize;
        start..start + self.len as usize
    }

    fn len(self) -> usize {
        self.len as usize
    }
}

/// Contiguous byte arena of NUL-separated lowercase strings for single-pass
/// linear-scan substring search.
#[derive(Default)]
struct LowerArena {
    bytes: String,
    spans: Vec<Span>,
}

impl LowerArena {
    fn push(&mut self, lower: &str) {
        let start = self.bytes.len();
        self.bytes.push_str(lower);
        self.bytes.push('\0');
        self.spans.push(Span::from_bounds(start, lower.len()));
    }

    fn get(&self, slot: usize) -> &str {
        &self.bytes[self.spans[slot].range()]
    }

    /// Scans the contiguous buffer once when `lower_query` has no NUL byte
    /// (building the Two-Way searcher once instead of once per string) and
    /// sets the matching bits.
    fn match_bitset(&self, lower_query: &str) -> BitSet {
        let mut bits = BitSet::new(self.spans.len());
        if self.spans.is_empty() {
            return bits;
        }
        let bytes = self.bytes.as_str();
        if lower_query.is_empty() || lower_query.as_bytes().contains(&0) {
            for (slot, span) in self.spans.iter().enumerate() {
                if bytes[span.range()].contains(lower_query) {
                    bits.set(slot);
                }
            }
            return bits;
        }
        let mut slot = 0_usize;
        let mut skip_until = 0_usize;
        for (pos, _) in bytes.match_indices(lower_query) {
            if pos < skip_until {
                continue;
            }
            let end = (self.spans[slot].start + self.spans[slot].len) as usize;
            if pos >= end {
                slot += 1;
                if slot < self.spans.len()
                    && pos >= (self.spans[slot].start + self.spans[slot].len) as usize
                {
                    slot += self.spans[slot..]
                        .partition_point(|s| (s.start + s.len) as usize <= pos);
                }
            }
            if slot >= self.spans.len() {
                break;
            }
            let span = self.spans[slot];
            let start = span.start as usize;
            let span_end = start + span.len as usize;
            if pos >= start && pos + lower_query.len() <= span_end {
                bits.set(slot);
                skip_until = span_end + 1;
            }
        }
        bits
    }
}

/// Compact bitset over slot indices; 16,384 slots occupy 2 KiB (L1-resident).
struct BitSet {
    words: Vec<u64>,
    count: usize,
}

impl BitSet {
    fn new(len: usize) -> Self {
        Self {
            words: vec![0_u64; len.div_ceil(64)],
            count: 0,
        }
    }

    #[inline]
    fn any(&self) -> bool {
        self.count > 0
    }

    #[inline]
    fn set(&mut self, index: usize) {
        let word = &mut self.words[index / 64];
        let mask = 1_u64 << (index % 64);
        if *word & mask == 0 {
            *word |= mask;
            self.count += 1;
        }
    }

    #[inline]
    fn contains(&self, index: usize) -> bool {
        (self.words[index / 64] & (1_u64 << (index % 64))) != 0
    }

    fn iter_ones(&self) -> impl Iterator<Item = usize> + '_ {
        self.words.iter().enumerate().flat_map(|(w_idx, &word)| {
            let mut rem = word;
            let base = w_idx * 64;
            std::iter::from_fn(move || {
                if rem == 0 {
                    return None;
                }
                let tz = rem.trailing_zeros() as usize;
                rem &= rem - 1;
                Some(base + tz)
            })
        })
    }
}

const MISSING_OBJ: u32 = u32::MAX;

/// Maps SQLite integer `oid` to dense object index `obj_idx`. Uses a direct
/// array when `oid`s are dense (normal append-only tables), falling back to a
/// hash map if `oid`s are negative or very sparse.
enum OidIndex {
    Dense(Vec<u32>),
    Sparse(HashMap<i64, u32>),
}

impl Default for OidIndex {
    fn default() -> Self {
        Self::Dense(Vec::new())
    }
}

impl OidIndex {
    fn with_hint(max_oid: i64, count: usize) -> Self {
        if max_oid >= 0 && (max_oid as usize) <= count.saturating_mul(2).saturating_add(1024) {
            Self::Dense(vec![MISSING_OBJ; max_oid as usize + 1])
        } else {
            Self::Sparse(HashMap::with_capacity(count))
        }
    }

    #[inline]
    fn get(&self, oid: i64) -> Option<u32> {
        match self {
            Self::Dense(table) => {
                let idx = usize::try_from(oid).ok()?;
                let val = *table.get(idx)?;
                (val != MISSING_OBJ).then_some(val)
            }
            Self::Sparse(map) => map.get(&oid).copied(),
        }
    }

    fn insert(&mut self, oid: i64, obj_idx: u32) {
        match self {
            Self::Dense(table) => {
                if let Ok(idx) = usize::try_from(oid) {
                    // Stay dense while within 2x + 1024 of current size.
                    if idx < table.len() {
                        table[idx] = obj_idx;
                        return;
                    }
                    if idx <= table.len().saturating_mul(2).saturating_add(1024) {
                        table.resize(idx + 1, MISSING_OBJ);
                        table[idx] = obj_idx;
                        return;
                    }
                }
                let mut map = HashMap::with_capacity(table.len() + 1);
                for (i, &val) in table.iter().enumerate() {
                    if val != MISSING_OBJ {
                        map.insert(i as i64, val);
                    }
                }
                map.insert(oid, obj_idx);
                *self = Self::Sparse(map);
            }
            Self::Sparse(map) => {
                map.insert(oid, obj_idx);
            }
        }
    }

    fn remove(&mut self, oid: i64) {
        match self {
            Self::Dense(table) => {
                if let Ok(idx) = usize::try_from(oid)
                    && let Some(slot) = table.get_mut(idx)
                {
                    *slot = MISSING_OBJ;
                }
            }
            Self::Sparse(map) => {
                map.remove(&oid);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct ObjectEntry {
    oid: i64,
    tags: Span,
    collections: Span,
}

/// Tag order everywhere: namespace ASC, created_at DESC, insertion DESC.
fn tag_order(tag: &CachedTag) -> (&str, Reverse<i64>, Reverse<i64>) {
    (
        tag.namespace.as_str(),
        Reverse(tag.created_at),
        Reverse(tag.key),
    )
}

/// Each object's tags and collections, decoded once and patched by the
/// container's own writes.
pub struct ReadCache {
    tags: Vec<CachedTag>,
    /// True while `tags` is in `tag_order` (so slot index == rank).
    tags_sorted: bool,
    tag_lowers: LowerArena,
    /// Slot of each tag by its integer key.
    tag_slots: HashMap<i64, u32>,

    collections: Vec<CachedCollection>,
    col_lowers: LowerArena,
    collection_slots: HashMap<i64, u32>,

    /// Flat CSR arenas holding all objects' tag/collection slot lists.
    tag_links: Vec<u32>,
    col_links: Vec<u32>,
    /// Per-object metadata & CSR spans, indexed by `obj_idx`.
    objects: Vec<ObjectEntry>,
    by_oid: OidIndex,
    by_id: HashMap<String, u32>,
}

/// Which tags and collections a text search hits, by slot: each one is
/// tested once per search, not once per object linking it.
struct TextHits {
    tags: BitSet,
    collections: BitSet,
}

impl TextHits {
    fn any(&self) -> bool {
        self.tags.any() || self.collections.any()
    }

    fn total_matches(&self) -> usize {
        self.tags.count + self.collections.count
    }
}

impl ReadCache {
    fn load(conn: &Connection) -> Result<Self> {
        // Load all tags, then sort into canonical `tag_order` once so slot
        // indices are already ordered everywhere.
        let mut tags = Vec::new();
        {
            let mut stmt =
                conn.prepare("SELECT tid, id, namespace, text, created_at FROM nvlhd_tags")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let text: String = row.get(3)?;
                tags.push(CachedTag {
                    id: row.get(1)?,
                    namespace: row.get(2)?,
                    lower: text.to_lowercase(),
                    text,
                    created_at: row.get(4)?,
                    key: row.get(0)?,
                });
            }
        }
        tags.sort_unstable_by(|a, b| tag_order(a).cmp(&tag_order(b)));
        let mut tag_slots = HashMap::with_capacity(tags.len());
        let mut tag_lowers = LowerArena::default();
        tag_lowers.spans.reserve(tags.len());
        for (slot, tag) in tags.iter().enumerate() {
            tag_slots.insert(tag.key, slot as u32);
            tag_lowers.push(&tag.lower);
        }

        let mut collections = Vec::new();
        let mut collection_slots = HashMap::new();
        let mut col_lowers = LowerArena::default();
        {
            let mut stmt =
                conn.prepare("SELECT cid, id, title, created_at FROM nvlhd_collections")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let key: i64 = row.get(0)?;
                let title: String = row.get(2)?;
                let lower = title.to_lowercase();
                let slot = collections.len() as u32;
                collection_slots.insert(key, slot);
                col_lowers.push(&lower);
                collections.push(CachedCollection {
                    id: row.get(1)?,
                    lower,
                    title,
                    created_at: row.get(3)?,
                    key,
                });
            }
        }

        let (obj_count, max_oid): (i64, i64) = conn.query_row(
            "SELECT COUNT(*), COALESCE(MAX(oid), 0) FROM nvlhd_objects",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let cap = obj_count.max(0) as usize;
        let mut cache = Self {
            tags,
            tags_sorted: true,
            tag_lowers,
            tag_slots,
            collections,
            col_lowers,
            collection_slots,
            tag_links: Vec::new(),
            col_links: Vec::new(),
            objects: Vec::with_capacity(cap),
            by_oid: OidIndex::with_hint(max_oid, cap),
            by_id: HashMap::with_capacity(cap),
        };

        // Scan tag links sequentially in PK order without joining `nvlhd_objects`.
        {
            let mut stmt = conn.prepare("SELECT oid, tid FROM nvlhd_object_tags ORDER BY oid")?;
            let mut rows = stmt.query([])?;
            let mut cur_oid: Option<i64> = None;
            let mut cur_obj: u32 = 0;
            let mut span_start: usize = 0;
            let finish_tags = |tag_links: &mut Vec<u32>,
                               objects: &mut [ObjectEntry],
                               obj_idx: u32,
                               start: usize| {
                let slice = &mut tag_links[start..];
                // `tags` is sorted in `tag_order`, so sorting u32 slots puts
                // them directly in `tag_order`.
                slice.sort_unstable();
                let unique = dedup_slice(slice);
                tag_links.truncate(start + unique);
                objects[obj_idx as usize].tags = Span::from_bounds(start, unique);
            };
            while let Some(row) = rows.next()? {
                let oid: i64 = row.get(0)?;
                if cur_oid != Some(oid) {
                    if cur_oid.is_some() {
                        finish_tags(&mut cache.tag_links, &mut cache.objects, cur_obj, span_start);
                    }
                    let obj_idx = cache.objects.len() as u32;
                    cache.objects.push(ObjectEntry {
                        oid,
                        tags: Span::default(),
                        collections: Span::default(),
                    });
                    cache.by_oid.insert(oid, obj_idx);
                    cur_oid = Some(oid);
                    cur_obj = obj_idx;
                    span_start = cache.tag_links.len();
                }
                if let Some(&slot) = cache.tag_slots.get(&row.get::<_, i64>(1)?) {
                    cache.tag_links.push(slot);
                }
            }
            if cur_oid.is_some() {
                finish_tags(&mut cache.tag_links, &mut cache.objects, cur_obj, span_start);
            }
        }

        // Scan collection links sequentially in index order without joining `nvlhd_objects`.
        {
            let mut stmt =
                conn.prepare("SELECT oid, cid FROM nvlhd_collection_objects ORDER BY oid")?;
            let mut rows = stmt.query([])?;
            let mut cur_oid: Option<i64> = None;
            let mut cur_obj: u32 = 0;
            let mut span_start: usize = 0;
            let finish_cols = |col_links: &mut Vec<u32>,
                               collections: &[CachedCollection],
                               objects: &mut [ObjectEntry],
                               obj_idx: u32,
                               start: usize| {
                let slice = &mut col_links[start..];
                sort_collection_slice(slice, collections);
                let unique = dedup_slice(slice);
                col_links.truncate(start + unique);
                objects[obj_idx as usize].collections = Span::from_bounds(start, unique);
            };
            while let Some(row) = rows.next()? {
                let oid: i64 = row.get(0)?;
                if cur_oid != Some(oid) {
                    if cur_oid.is_some() {
                        finish_cols(
                            &mut cache.col_links,
                            &cache.collections,
                            &mut cache.objects,
                            cur_obj,
                            span_start,
                        );
                    }
                    let obj_idx = match cache.by_oid.get(oid) {
                        Some(existing) => existing,
                        None => {
                            let idx = cache.objects.len() as u32;
                            cache.objects.push(ObjectEntry {
                                oid,
                                tags: Span::default(),
                                collections: Span::default(),
                            });
                            cache.by_oid.insert(oid, idx);
                            idx
                        }
                    };
                    cur_oid = Some(oid);
                    cur_obj = obj_idx;
                    span_start = cache.col_links.len();
                }
                if let Some(&slot) = cache.collection_slots.get(&row.get::<_, i64>(1)?) {
                    cache.col_links.push(slot);
                }
            }
            if cur_oid.is_some() {
                finish_cols(
                    &mut cache.col_links,
                    &cache.collections,
                    &mut cache.objects,
                    cur_obj,
                    span_start,
                );
            }
        }

        // Populate text `id -> obj_idx` in one sequential scan of `nvlhd_objects`,
        // reading `id` strings only for objects that have at least one link.
        if !cache.objects.is_empty() {
            let mut stmt = conn.prepare("SELECT oid, id FROM nvlhd_objects")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let oid: i64 = row.get(0)?;
                if let Some(obj_idx) = cache.by_oid.get(oid) {
                    let id: String = row.get(1)?;
                    cache.by_id.insert(id, obj_idx);
                }
            }
        }

        Ok(cache)
    }

    /// Row: key, id, namespace, text, created_at.
    fn push_tag(&mut self, row: &rusqlite::Row<'_>) -> Result<u32> {
        let key: i64 = row.get(0)?;
        if let Some(&slot) = self.tag_slots.get(&key) {
            return Ok(slot);
        }
        let text: String = row.get(3)?;
        let lower = text.to_lowercase();
        let slot = self.tags.len() as u32;
        self.tag_slots.insert(key, slot);
        self.tag_lowers.push(&lower);
        self.tags.push(CachedTag {
            id: row.get(1)?,
            namespace: row.get(2)?,
            lower,
            text,
            created_at: row.get(4)?,
            key,
        });
        if slot > 0 {
            let prev = &self.tags[slot as usize - 1];
            let curr = &self.tags[slot as usize];
            if tag_order(prev) > tag_order(curr) {
                self.tags_sorted = false;
            }
        }
        Ok(slot)
    }

    /// Row: key, id, title, created_at.
    fn push_collection(&mut self, row: &rusqlite::Row<'_>) -> Result<u32> {
        let key: i64 = row.get(0)?;
        if let Some(&slot) = self.collection_slots.get(&key) {
            return Ok(slot);
        }
        let title: String = row.get(2)?;
        let lower = title.to_lowercase();
        let slot = self.collections.len() as u32;
        self.collection_slots.insert(key, slot);
        self.col_lowers.push(&lower);
        self.collections.push(CachedCollection {
            id: row.get(1)?,
            lower,
            title,
            created_at: row.get(3)?,
            key,
        });
        Ok(slot)
    }

    pub(crate) fn refresh_object(&mut self, conn: &Connection, object_id: &str) -> Result<()> {
        let oid: Option<i64> = conn
            .prepare_cached("SELECT oid FROM nvlhd_objects WHERE id = ?1")?
            .query_row(params![object_id], |row| row.get(0))
            .optional()?;
        let Some(oid) = oid else {
            if let Some(obj_idx) = self.by_id.remove(object_id) {
                let entry = self.objects[obj_idx as usize];
                self.by_oid.remove(entry.oid);
                self.objects[obj_idx as usize].tags = Span::default();
                self.objects[obj_idx as usize].collections = Span::default();
            }
            return Ok(());
        };
        let mut tags = Vec::new();
        {
            let mut stmt = conn.prepare_cached(
                "SELECT t.tid, t.id, t.namespace, t.text, t.created_at
                 FROM nvlhd_object_tags ot
                 JOIN nvlhd_tags t ON t.tid = ot.tid
                 WHERE ot.oid = ?1",
            )?;
            let mut rows = stmt.query(params![oid])?;
            while let Some(row) = rows.next()? {
                tags.push(self.push_tag(row)?);
            }
        }
        let mut collections = Vec::new();
        {
            let mut stmt = conn.prepare_cached(
                "SELECT c.cid, c.id, c.title, c.created_at
                 FROM nvlhd_collection_objects co
                 JOIN nvlhd_collections c ON c.cid = co.cid
                 WHERE co.oid = ?1",
            )?;
            let mut rows = stmt.query(params![oid])?;
            while let Some(row) = rows.next()? {
                collections.push(self.push_collection(row)?);
            }
        }
        if tags.is_empty() && collections.is_empty() {
            if let Some(obj_idx) = self.by_id.remove(object_id) {
                self.by_oid.remove(oid);
                self.objects[obj_idx as usize].tags = Span::default();
                self.objects[obj_idx as usize].collections = Span::default();
            }
            return Ok(());
        }
        if self.tags_sorted {
            tags.sort_unstable();
        } else {
            let all_tags = &self.tags;
            tags.sort_unstable_by_key(|&slot| tag_order(&all_tags[slot as usize]));
        }
        tags.dedup();
        sort_collection_slice(&mut collections, &self.collections);
        collections.dedup();

        if let Some(&obj_idx) = self.by_id.get(object_id) {
            let entry = &mut self.objects[obj_idx as usize];
            entry.oid = oid;
            entry.tags = store_span(&mut self.tag_links, entry.tags, &tags);
            entry.collections = store_span(&mut self.col_links, entry.collections, &collections);
            self.by_oid.insert(oid, obj_idx);
        } else {
            let tag_span = append_span(&mut self.tag_links, &tags);
            let col_span = append_span(&mut self.col_links, &collections);
            let obj_idx = self.objects.len() as u32;
            self.objects.push(ObjectEntry {
                oid,
                tags: tag_span,
                collections: col_span,
            });
            self.by_oid.insert(oid, obj_idx);
            self.by_id.insert(object_id.to_owned(), obj_idx);
        }
        Ok(())
    }

    #[inline]
    fn tag_slots_for(&self, obj_idx: u32) -> &[u32] {
        &self.tag_links[self.objects[obj_idx as usize].tags.range()]
    }

    #[inline]
    fn col_slots_for(&self, obj_idx: u32) -> &[u32] {
        &self.col_links[self.objects[obj_idx as usize].collections.range()]
    }

    /// An object's tags in tag order (namespace ASC, created_at DESC,
    /// insertion DESC), each once.
    pub fn object_tags(&self, object_id: &str) -> impl Iterator<Item = &CachedTag> {
        let slots = self
            .by_id
            .get(object_id)
            .map(|&idx| self.tag_slots_for(idx))
            .unwrap_or_default();
        slots.iter().map(|&slot| &self.tags[slot as usize])
    }

    /// An object's collections, newest first.
    pub fn object_collections(&self, object_id: &str) -> impl Iterator<Item = &CachedCollection> {
        let slots = self
            .by_id
            .get(object_id)
            .map(|&idx| self.col_slots_for(idx))
            .unwrap_or_default();
        slots.iter().map(|&slot| &self.collections[slot as usize])
    }

    /// Returns both the tag and collection iterators for `object_id` with a
    /// single hash lookup.
    pub fn object_links(
        &self,
        object_id: &str,
    ) -> (
        impl Iterator<Item = &CachedTag> + Clone,
        impl Iterator<Item = &CachedCollection> + Clone,
    ) {
        let (tag_slots, col_slots) = match self.by_id.get(object_id) {
            Some(&idx) => (self.tag_slots_for(idx), self.col_slots_for(idx)),
            None => (&[][..], &[][..]),
        };
        (
            tag_slots.iter().map(|&slot| &self.tags[slot as usize]),
            col_slots
                .iter()
                .map(|&slot| &self.collections[slot as usize]),
        )
    }

    /// Whether a tag text or collection title of the object contains
    /// `lower_query` (already lowercase). Tests only this object's own links.
    pub fn matches_text(&self, object_id: &str, lower_query: &str) -> bool {
        let Some(&idx) = self.by_id.get(object_id) else {
            return false;
        };
        self.tag_slots_for(idx)
            .iter()
            .any(|&slot| self.tag_lowers.get(slot as usize).contains(lower_query))
            || self
                .col_slots_for(idx)
                .iter()
                .any(|&slot| self.col_lowers.get(slot as usize).contains(lower_query))
    }

    fn text_hits(&self, lower_query: &str) -> TextHits {
        TextHits {
            tags: self.tag_lowers.match_bitset(lower_query),
            collections: self.col_lowers.match_bitset(lower_query),
        }
    }

    #[inline]
    fn oid_hits(&self, oid: i64, hits: &TextHits) -> bool {
        let Some(idx) = self.by_oid.get(oid) else {
            return false;
        };
        let entry = self.objects[idx as usize];
        (hits.tags.any()
            && self.tag_links[entry.tags.range()]
                .iter()
                .any(|&slot| hits.tags.contains(slot as usize)))
            || (hits.collections.any()
                && self.col_links[entry.collections.range()]
                    .iter()
                    .any(|&slot| hits.collections.contains(slot as usize)))
    }

    /// Collects the SQLite integer keys (`tid`, `cid`) of matching tags and
    /// collections so selective text searches can run through SQLite's indexes.
    fn hit_keys(&self, hits: &TextHits) -> (Vec<i64>, Vec<i64>) {
        let tids = hits
            .tags
            .iter_ones()
            .map(|slot| self.tags[slot].key)
            .collect();
        let cids = hits
            .collections
            .iter_ones()
            .map(|slot| self.collections[slot].key)
            .collect();
        (tids, cids)
    }

    /// Every tag linked to at least one `visible` object, with that count,
    /// in tag order.
    pub fn tag_counts(&self, visible: impl Fn(&str) -> bool) -> Vec<(&CachedTag, u32)> {
        let mut counts = vec![0_u32; self.tags.len()];
        for (object_id, &idx) in &self.by_id {
            if visible(object_id) {
                for &slot in self.tag_slots_for(idx) {
                    counts[slot as usize] += 1;
                }
            }
        }
        let mut linked = counts
            .into_iter()
            .enumerate()
            .filter(|&(_, count)| count > 0)
            .map(|(slot, count)| (&self.tags[slot], count))
            .collect::<Vec<_>>();
        if !self.tags_sorted {
            linked.sort_unstable_by_key(|(tag, _)| tag_order(tag));
        }
        linked
    }

    /// Every linked tag with its object ids (ascending), in tag order.
    pub fn linked_tags(&self) -> Vec<(&CachedTag, Vec<&str>)> {
        let mut objects: Vec<(&str, u32)> = self
            .by_id
            .iter()
            .map(|(id, &idx)| (id.as_str(), idx))
            .collect();
        objects.sort_unstable_by(|a, b| a.0.cmp(b.0));

        // Pre-count so each tag's Vec allocates once with exact capacity.
        let mut counts = vec![0_u32; self.tags.len()];
        for &(_, idx) in &objects {
            for &slot in self.tag_slots_for(idx) {
                counts[slot as usize] += 1;
            }
        }
        let mut by_slot: Vec<Vec<&str>> = counts
            .into_iter()
            .map(|c| Vec::with_capacity(c as usize))
            .collect();
        for (object_id, idx) in objects {
            for &slot in self.tag_slots_for(idx) {
                by_slot[slot as usize].push(object_id);
            }
        }
        let mut linked = by_slot
            .into_iter()
            .enumerate()
            .filter(|(_, objects)| !objects.is_empty())
            .map(|(slot, objects)| (&self.tags[slot], objects))
            .collect::<Vec<_>>();
        if !self.tags_sorted {
            linked.sort_unstable_by_key(|(tag, _)| tag_order(tag));
        }
        linked
    }

    /// Objects with at least one tag or collection link.
    pub fn linked_object_count(&self) -> usize {
        self.by_id.len()
    }
}

/// Deduplicates a sorted slice in place and returns its new length.
fn dedup_slice(slice: &mut [u32]) -> usize {
    if slice.len() < 2 {
        return slice.len();
    }
    let mut write = 0;
    for read in 1..slice.len() {
        if slice[read] != slice[write] {
            write += 1;
            slice[write] = slice[read];
        }
    }
    write + 1
}

fn append_span(arena: &mut Vec<u32>, values: &[u32]) -> Span {
    let start = arena.len();
    arena.extend_from_slice(values);
    Span::from_bounds(start, values.len())
}

/// Reuses `existing` in place when `values` fits; otherwise appends to `arena`.
fn store_span(arena: &mut Vec<u32>, existing: Span, values: &[u32]) -> Span {
    if values.len() <= existing.len() {
        let start = existing.start as usize;
        arena[start..start + values.len()].copy_from_slice(values);
        Span::from_bounds(start, values.len())
    } else {
        append_span(arena, values)
    }
}

fn sort_collection_slice(slots: &mut [u32], collections: &[CachedCollection]) {
    slots.sort_unstable_by_key(|&slot| {
        let collection = &collections[slot as usize];
        (Reverse(collection.created_at), Reverse(collection.key))
    });
}

impl Container {
    /// Runs `read` against the read cache, loading it on first use.
    pub fn with_cache<T>(&self, read: impl FnOnce(&ReadCache) -> Result<T>) -> Result<T> {
        let mut slot = self.cache.borrow_mut();
        if slot.is_none() {
            *slot = Some(ReadCache::load(self.conn())?);
        }
        read(slot.as_ref().expect("loaded above"))
    }

    /// Drops the read cache; the next read rebuilds it.
    pub fn invalidate_cache(&self) {
        self.cache.replace(None);
    }

    pub fn query(&self) -> Query<'_> {
        Query {
            c: self,
            created_after: None,
            kind: None,
            membership: Membership::Any,
            within: Vec::new(),
            tags: Vec::new(),
            text: None,
            sort: Sort::Newest,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    /// created_at DESC, id DESC.
    Newest,
    /// created_at ASC, id DESC.
    Oldest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Membership {
    Any,
    InSome,
    InNone,
    AnyOf(Vec<String>),
    AllOf(Vec<String>),
}

/// A filtered, sorted listing of objects. See [`Container::query`].
pub struct Query<'c> {
    c: &'c Container,
    created_after: Option<i64>,
    kind: Option<String>,
    membership: Membership,
    within: Vec<String>,
    tags: Vec<(String, String)>,
    text: Option<String>,
    sort: Sort,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryPage {
    /// `(object id, created_at)`.
    pub rows: Vec<(String, i64)>,
    pub total: usize,
}

impl<'c> Query<'c> {
    /// Objects created at or after `ts`.
    pub fn created_after(mut self, ts: i64) -> Self {
        self.created_after = Some(ts);
        self
    }

    pub fn kind(mut self, kind: &str) -> Self {
        self.kind = Some(kind.to_owned());
        self
    }

    /// Members of at least one collection.
    pub fn in_any_collection(mut self) -> Self {
        self.membership = Membership::InSome;
        self
    }

    /// Members of no collection.
    pub fn in_no_collection(mut self) -> Self {
        self.membership = Membership::InNone;
        self
    }

    /// Members of any of `ids` (none matches nothing).
    pub fn collections_any(mut self, ids: &[String]) -> Self {
        self.membership = Membership::AnyOf(ids.to_vec());
        self
    }

    /// Members of all of `ids` (none matches nothing).
    pub fn collections_all(mut self, ids: &[String]) -> Self {
        self.membership = Membership::AllOf(ids.to_vec());
        self
    }

    /// Additionally restricted to members of `id`.
    pub fn within(mut self, id: &str) -> Self {
        self.within.push(id.to_owned());
        self
    }

    /// Linked to the tag `(namespace, text)`.
    pub fn tag(mut self, namespace: &str, text: &str) -> Self {
        self.tags.push((namespace.to_owned(), normalize(text)));
        self
    }

    /// Case-insensitive substring of any tag text or collection title.
    pub fn text(mut self, query: &str) -> Self {
        let query = query.trim().to_lowercase();
        self.text = (!query.is_empty()).then_some(query);
        self
    }

    pub fn sort(mut self, sort: Sort) -> Self {
        self.sort = sort;
        self
    }

    fn where_clause(&self) -> (String, Vec<Value>) {
        let mut clauses = Vec::new();
        let mut values = Vec::new();
        if let Some(ts) = self.created_after {
            clauses.push("o.created_at >= ?".to_owned());
            values.push(Value::Integer(ts));
        }
        if let Some(kind) = &self.kind {
            clauses.push("o.kind = ?".to_owned());
            values.push(Value::Text(kind.clone()));
        }
        // Members of the collections `{ids}` names: driven from the
        // collection side, through the membership index.
        let members = |ids: &str| {
            format!(
                "o.oid IN (SELECT co.oid FROM nvlhd_collections c
                           JOIN nvlhd_collection_objects co ON co.cid = c.cid
                           WHERE c.id IN ({ids}))"
            )
        };
        let in_some = "EXISTS (SELECT 1 FROM nvlhd_collection_objects co WHERE co.oid = o.oid)";
        match &self.membership {
            Membership::Any => {}
            Membership::InSome => clauses.push(in_some.to_owned()),
            Membership::InNone => clauses.push(format!("NOT {in_some}")),
            Membership::AnyOf(ids) | Membership::AllOf(ids) if ids.is_empty() => {
                clauses.push("0".to_owned())
            }
            Membership::AnyOf(ids) => {
                clauses.push(members(&marks(ids.len())));
                values.extend(ids.iter().cloned().map(Value::Text));
            }
            Membership::AllOf(ids) => {
                clauses.push(format!(
                    "(SELECT COUNT(DISTINCT co.cid) FROM nvlhd_collections c
                      JOIN nvlhd_collection_objects co ON co.cid = c.cid
                      WHERE co.oid = o.oid AND c.id IN ({})) = ?",
                    marks(ids.len())
                ));
                values.extend(ids.iter().cloned().map(Value::Text));
                values.push(Value::Integer(ids.len() as i64));
            }
        }
        for id in &self.within {
            clauses.push(members("?"));
            values.push(Value::Text(id.clone()));
        }
        for (namespace, text) in &self.tags {
            // From the tag to its links, not a probe per object.
            clauses.push(
                "o.oid IN (SELECT ot.oid FROM nvlhd_tags t
                           JOIN nvlhd_object_tags ot ON ot.tid = t.tid
                           WHERE t.namespace = ? AND t.text_norm = ?)"
                    .to_owned(),
            );
            values.push(Value::Text(namespace.clone()));
            values.push(Value::Text(text.clone()));
        }
        let clause = if clauses.is_empty() {
            "1".to_owned()
        } else {
            clauses.join(" AND ")
        };
        (clause, values)
    }

    fn order(&self) -> &'static str {
        match self.sort {
            Sort::Newest => "o.created_at DESC, o.id DESC",
            Sort::Oldest => "o.created_at ASC, o.id DESC",
        }
    }

    /// Maximum matching tags + collections for which text search drives the
    /// query through SQLite's link indexes instead of scanning `nvlhd_objects`.
    const SELECTIVE_TEXT_LIMIT: usize = 32;

    fn append_text_clause(clause: &mut String, values: &mut Vec<Value>, tids: &[i64], cids: &[i64]) {
        let mut parts = Vec::with_capacity(2);
        if !tids.is_empty() {
            parts.push(format!(
                "SELECT ot.oid FROM nvlhd_object_tags ot WHERE ot.tid IN ({})",
                marks(tids.len())
            ));
            values.extend(tids.iter().copied().map(Value::Integer));
        }
        if !cids.is_empty() {
            parts.push(format!(
                "SELECT co.oid FROM nvlhd_collection_objects co WHERE co.cid IN ({})",
                marks(cids.len())
            ));
            values.extend(cids.iter().copied().map(Value::Integer));
        }
        let sub = parts.join(" UNION ");
        let filter = format!("o.oid IN ({sub})");
        if clause == "1" {
            *clause = filter;
        } else {
            clause.push_str(" AND ");
            clause.push_str(&filter);
        }
    }

    fn query_all_sql(&self, clause: &str, values: &[Value]) -> Result<Vec<(String, i64)>> {
        let sql = format!(
            "SELECT o.id, o.created_at FROM nvlhd_objects o WHERE {clause} ORDER BY {}",
            self.order()
        );
        let mut stmt = self.c.conn().prepare(&sql)?;
        let rows = stmt
            .query_map(params_from_iter(values.iter()), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    fn query_page_sql(
        &self,
        clause: &str,
        values: Vec<Value>,
        offset: usize,
        limit: usize,
    ) -> Result<QueryPage> {
        let total: i64 = self.c.conn().query_row(
            &format!("SELECT COUNT(*) FROM nvlhd_objects o WHERE {clause}"),
            params_from_iter(values.iter()),
            |row| row.get(0),
        )?;
        let mut paged = values;
        paged.push(Value::Integer(
            i64::try_from(limit).map_err(|_| Error::Invalid("limit"))?,
        ));
        paged.push(Value::Integer(
            i64::try_from(offset).map_err(|_| Error::Invalid("offset"))?,
        ));
        let sql = format!(
            "SELECT o.id, o.created_at FROM nvlhd_objects o WHERE {clause}
             ORDER BY {} LIMIT ? OFFSET ?",
            self.order()
        );
        let rows = {
            let mut stmt = self.c.conn().prepare(&sql)?;
            stmt.query_map(params_from_iter(paged.iter()), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?
        };
        Ok(QueryPage {
            rows,
            total: total.max(0) as usize,
        })
    }

    /// Every matching row, sorted.
    pub fn all(&self) -> Result<Vec<(String, i64)>> {
        if let Some(text) = &self.text {
            return self.c.with_cache(|cache| {
                let hits = cache.text_hits(text);
                if !hits.any() {
                    return Ok(Vec::new());
                }
                let (mut clause, mut values) = self.where_clause();
                if hits.total_matches() <= Self::SELECTIVE_TEXT_LIMIT {
                    let (tids, cids) = cache.hit_keys(&hits);
                    Self::append_text_clause(&mut clause, &mut values, &tids, &cids);
                    return self.query_all_sql(&clause, &values);
                }
                let sql = format!(
                    "SELECT o.oid, o.id, o.created_at FROM nvlhd_objects o WHERE {clause} ORDER BY {}",
                    self.order()
                );
                let mut stmt = self.c.conn().prepare(&sql)?;
                let mut rows = stmt.query(params_from_iter(values.iter()))?;
                let mut out = Vec::new();
                while let Some(row) = rows.next()? {
                    let oid: i64 = row.get(0)?;
                    if cache.oid_hits(oid, &hits) {
                        out.push((row.get::<_, String>(1)?, row.get::<_, i64>(2)?));
                    }
                }
                Ok(out)
            });
        }
        let (clause, values) = self.where_clause();
        self.query_all_sql(&clause, &values)
    }

    /// One page of matching rows and the total count.
    pub fn page(&self, offset: usize, limit: usize) -> Result<QueryPage> {
        if let Some(text) = &self.text {
            return self.c.with_cache(|cache| {
                let hits = cache.text_hits(text);
                if !hits.any() {
                    return Ok(QueryPage {
                        rows: Vec::new(),
                        total: 0,
                    });
                }
                let (mut clause, mut values) = self.where_clause();
                if hits.total_matches() <= Self::SELECTIVE_TEXT_LIMIT {
                    let (tids, cids) = cache.hit_keys(&hits);
                    Self::append_text_clause(&mut clause, &mut values, &tids, &cids);
                    return self.query_page_sql(&clause, values, offset, limit);
                }
                let sql = format!(
                    "SELECT o.oid, o.id, o.created_at FROM nvlhd_objects o WHERE {clause} ORDER BY {}",
                    self.order()
                );
                let mut stmt = self.c.conn().prepare(&sql)?;
                let mut rows = stmt.query(params_from_iter(values.iter()))?;
                let mut page_rows = Vec::with_capacity(limit.min(1024));
                let mut total = 0_usize;
                while let Some(row) = rows.next()? {
                    let oid: i64 = row.get(0)?;
                    if cache.oid_hits(oid, &hits) {
                        if total >= offset && page_rows.len() < limit {
                            page_rows.push((row.get::<_, String>(1)?, row.get::<_, i64>(2)?));
                        }
                        total += 1;
                    }
                }
                Ok(QueryPage {
                    rows: page_rows,
                    total,
                })
            });
        }
        let (clause, values) = self.where_clause();
        self.query_page_sql(&clause, values, offset, limit)
    }
}

fn marks(count: usize) -> String {
    vec!["?"; count].join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lower_arena_never_matches_across_entries() {
        let mut arena = LowerArena::default();
        arena.push("alpha");
        arena.push("beta");
        arena.push("bananana");
        arena.push("gamma");

        // Substring spanning end of "alpha" and start of "beta" must not match.
        let cross = arena.match_bitset("hab");
        assert!(!cross.any());

        // Repeated occurrence inside one entry counts once.
        let repeat = arena.match_bitset("an");
        assert_eq!(repeat.count, 1);
        assert!(repeat.contains(2));

        // Multiple entries match accurately.
        let multi = arena.match_bitset("a");
        assert_eq!(multi.count, 4);
        assert_eq!(multi.iter_ones().collect::<Vec<_>>(), vec![0, 1, 2, 3]);
    }
}
