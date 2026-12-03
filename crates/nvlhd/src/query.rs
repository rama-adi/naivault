//! The query builder and the in-memory read cache of tag and collection
//! links that substring search and per-row tag lists are answered from.

use std::cmp::Reverse;
use std::collections::HashMap;

use rusqlite::types::Value;
use rusqlite::{Connection, params, params_from_iter};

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

#[derive(Default)]
struct Links {
    /// Slots into `tags` in tag order, without duplicates.
    tags: Vec<u32>,
    /// Slots into `collections`, newest first.
    collections: Vec<u32>,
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
    /// Slot of each tag by its integer key.
    tag_slots: HashMap<i64, u32>,
    collections: Vec<CachedCollection>,
    collection_slots: HashMap<i64, u32>,
    objects: HashMap<String, Links>,
}

/// Which tags and collections a text search hits, by slot: each one is
/// tested once per search, not once per object linking it.
struct TextHits {
    tags: Vec<bool>,
    collections: Vec<bool>,
}

impl ReadCache {
    fn load(conn: &Connection) -> Result<Self> {
        let mut cache = Self {
            tags: Vec::new(),
            tag_slots: HashMap::new(),
            collections: Vec::new(),
            collection_slots: HashMap::new(),
            objects: HashMap::new(),
        };
        {
            let mut stmt =
                conn.prepare("SELECT tid, id, namespace, text, created_at FROM nvlhd_tags")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                cache.push_tag(row)?;
            }
        }
        {
            let mut stmt =
                conn.prepare("SELECT cid, id, title, created_at FROM nvlhd_collections")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                cache.push_collection(row)?;
            }
        }
        // Links come grouped by object (the index order), so each object's
        // id is read and hashed once, not once per link.
        cache.load_links(
            conn,
            "SELECT ot.oid, o.id, ot.tid FROM nvlhd_object_tags ot
             JOIN nvlhd_objects o ON o.oid = ot.oid ORDER BY ot.oid",
            |cache, key| cache.tag_slots.get(&key).copied(),
            |links| &mut links.tags,
        )?;
        cache.load_links(
            conn,
            "SELECT co.oid, o.id, co.cid FROM nvlhd_collection_objects co
             JOIN nvlhd_objects o ON o.oid = co.oid ORDER BY co.oid",
            |cache, key| cache.collection_slots.get(&key).copied(),
            |links| &mut links.collections,
        )?;
        // Rank every tag once; per-object sorts are then integer sorts.
        let mut order = (0..cache.tags.len() as u32).collect::<Vec<_>>();
        order.sort_unstable_by_key(|&slot| tag_order(&cache.tags[slot as usize]));
        let mut rank = vec![0_u32; order.len()];
        for (position, slot) in order.into_iter().enumerate() {
            rank[slot as usize] = position as u32;
        }
        for links in cache.objects.values_mut() {
            links.tags.sort_unstable_by_key(|&slot| rank[slot as usize]);
            links.tags.dedup();
            sort_collections(&mut links.collections, &cache.collections);
        }
        Ok(cache)
    }

    /// Rows `(object key, object id, linked key)`, ordered by object key.
    fn load_links(
        &mut self,
        conn: &Connection,
        sql: &str,
        slot: impl Fn(&Self, i64) -> Option<u32>,
        list: impl Fn(&mut Links) -> &mut Vec<u32>,
    ) -> Result<()> {
        let mut stmt = conn.prepare(sql)?;
        let mut rows = stmt.query([])?;
        let mut current: Option<(i64, Vec<u32>, String)> = None;
        let flush = |cache: &mut Self, current: Option<(i64, Vec<u32>, String)>| {
            if let Some((_, slots, id)) = current {
                list(cache.objects.entry(id).or_default()).extend(slots);
            }
        };
        while let Some(row) = rows.next()? {
            let oid: i64 = row.get(0)?;
            if current.as_ref().is_none_or(|(key, _, _)| *key != oid) {
                flush(self, current.take());
                current = Some((oid, Vec::new(), row.get(1)?));
            }
            if let (Some((_, slots, _)), Some(found)) = (current.as_mut(), slot(self, row.get(2)?))
            {
                slots.push(found);
            }
        }
        flush(self, current);
        Ok(())
    }

    /// Row: key, id, namespace, text, created_at.
    fn push_tag(&mut self, row: &rusqlite::Row<'_>) -> Result<u32> {
        let key: i64 = row.get(0)?;
        if let Some(&slot) = self.tag_slots.get(&key) {
            return Ok(slot);
        }
        let text: String = row.get(3)?;
        let slot = self.tags.len() as u32;
        self.tag_slots.insert(key, slot);
        self.tags.push(CachedTag {
            id: row.get(1)?,
            namespace: row.get(2)?,
            lower: text.to_lowercase(),
            text,
            created_at: row.get(4)?,
            key,
        });
        Ok(slot)
    }

    /// Row: key, id, title, created_at.
    fn push_collection(&mut self, row: &rusqlite::Row<'_>) -> Result<u32> {
        let key: i64 = row.get(0)?;
        if let Some(&slot) = self.collection_slots.get(&key) {
            return Ok(slot);
        }
        let title: String = row.get(2)?;
        let slot = self.collections.len() as u32;
        self.collection_slots.insert(key, slot);
        self.collections.push(CachedCollection {
            id: row.get(1)?,
            lower: title.to_lowercase(),
            title,
            created_at: row.get(3)?,
            key,
        });
        Ok(slot)
    }

    pub(crate) fn refresh_object(&mut self, conn: &Connection, object_id: &str) -> Result<()> {
        let mut tags = Vec::new();
        {
            let mut stmt = conn.prepare_cached(
                "SELECT t.tid, t.id, t.namespace, t.text, t.created_at
                 FROM nvlhd_objects o
                 JOIN nvlhd_object_tags ot ON ot.oid = o.oid
                 JOIN nvlhd_tags t ON t.tid = ot.tid
                 WHERE o.id = ?1",
            )?;
            let mut rows = stmt.query(params![object_id])?;
            while let Some(row) = rows.next()? {
                tags.push(self.push_tag(row)?);
            }
        }
        let mut collections = Vec::new();
        {
            let mut stmt = conn.prepare_cached(
                "SELECT c.cid, c.id, c.title, c.created_at
                 FROM nvlhd_objects o
                 JOIN nvlhd_collection_objects co ON co.oid = o.oid
                 JOIN nvlhd_collections c ON c.cid = co.cid
                 WHERE o.id = ?1",
            )?;
            let mut rows = stmt.query(params![object_id])?;
            while let Some(row) = rows.next()? {
                collections.push(self.push_collection(row)?);
            }
        }
        if tags.is_empty() && collections.is_empty() {
            self.objects.remove(object_id);
            return Ok(());
        }
        let all_tags = &self.tags;
        tags.sort_unstable_by_key(|&slot| tag_order(&all_tags[slot as usize]));
        tags.dedup();
        sort_collections(&mut collections, &self.collections);
        self.objects
            .insert(object_id.to_owned(), Links { tags, collections });
        Ok(())
    }

    /// An object's tags in tag order (namespace ASC, created_at DESC,
    /// insertion DESC), each once.
    pub fn object_tags(&self, object_id: &str) -> impl Iterator<Item = &CachedTag> {
        self.objects
            .get(object_id)
            .map(|links| links.tags.as_slice())
            .unwrap_or_default()
            .iter()
            .map(|&slot| &self.tags[slot as usize])
    }

    /// An object's collections, newest first.
    pub fn object_collections(&self, object_id: &str) -> impl Iterator<Item = &CachedCollection> {
        self.objects
            .get(object_id)
            .map(|links| links.collections.as_slice())
            .unwrap_or_default()
            .iter()
            .map(|&slot| &self.collections[slot as usize])
    }

    /// Whether a tag text or collection title of the object contains
    /// `lower_query` (already lowercase).
    pub fn matches_text(&self, object_id: &str, lower_query: &str) -> bool {
        self.links_hit(object_id, &self.text_hits(lower_query))
    }

    fn text_hits(&self, lower_query: &str) -> TextHits {
        TextHits {
            tags: self
                .tags
                .iter()
                .map(|tag| tag.lower.contains(lower_query))
                .collect(),
            collections: self
                .collections
                .iter()
                .map(|collection| collection.lower.contains(lower_query))
                .collect(),
        }
    }

    fn links_hit(&self, object_id: &str, hits: &TextHits) -> bool {
        self.objects.get(object_id).is_some_and(|links| {
            links.tags.iter().any(|&slot| hits.tags[slot as usize])
                || links
                    .collections
                    .iter()
                    .any(|&slot| hits.collections[slot as usize])
        })
    }

    /// Every tag linked to at least one `visible` object, with that count,
    /// in tag order.
    pub fn tag_counts(&self, visible: impl Fn(&str) -> bool) -> Vec<(&CachedTag, u32)> {
        let mut counts = vec![0_u32; self.tags.len()];
        for (object_id, links) in &self.objects {
            if visible(object_id) {
                for &slot in &links.tags {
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
        linked.sort_unstable_by_key(|(tag, _)| tag_order(tag));
        linked
    }

    /// Every linked tag with its object ids (ascending), in tag order.
    pub fn linked_tags(&self) -> Vec<(&CachedTag, Vec<&str>)> {
        let mut object_ids = self.objects.keys().map(String::as_str).collect::<Vec<_>>();
        object_ids.sort_unstable();
        let mut by_slot = vec![Vec::new(); self.tags.len()];
        for object_id in object_ids {
            for &slot in &self.objects[object_id].tags {
                by_slot[slot as usize].push(object_id);
            }
        }
        let mut linked = by_slot
            .into_iter()
            .enumerate()
            .filter(|(_, objects)| !objects.is_empty())
            .map(|(slot, objects)| (&self.tags[slot], objects))
            .collect::<Vec<_>>();
        linked.sort_unstable_by_key(|(tag, _)| tag_order(tag));
        linked
    }

    /// Objects with at least one tag or collection link.
    pub fn linked_object_count(&self) -> usize {
        self.objects.len()
    }
}

fn sort_collections(slots: &mut Vec<u32>, collections: &[CachedCollection]) {
    slots.sort_unstable_by_key(|&slot| {
        let collection = &collections[slot as usize];
        (Reverse(collection.created_at), Reverse(collection.key))
    });
    slots.dedup();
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

    /// Every matching row, sorted.
    pub fn all(&self) -> Result<Vec<(String, i64)>> {
        let (clause, values) = self.where_clause();
        let sql = format!(
            "SELECT o.id, o.created_at FROM nvlhd_objects o WHERE {clause} ORDER BY {}",
            self.order()
        );
        let rows = {
            let mut stmt = self.c.conn().prepare(&sql)?;
            stmt.query_map(params_from_iter(values.iter()), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?
        };
        match &self.text {
            None => Ok(rows),
            Some(text) => self.c.with_cache(|cache| {
                let hits = cache.text_hits(text);
                Ok(rows
                    .into_iter()
                    .filter(|(id, _)| cache.links_hit(id, &hits))
                    .collect())
            }),
        }
    }

    /// One page of matching rows and the total count.
    pub fn page(&self, offset: usize, limit: usize) -> Result<QueryPage> {
        if self.text.is_some() {
            let rows = self.all()?;
            let total = rows.len();
            return Ok(QueryPage {
                rows: rows.into_iter().skip(offset).take(limit).collect(),
                total,
            });
        }
        let (clause, values) = self.where_clause();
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
}

fn marks(count: usize) -> String {
    vec!["?"; count].join(",")
}
