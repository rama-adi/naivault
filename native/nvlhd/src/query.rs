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
    rowid: i64,
}

#[derive(Debug, Clone)]
pub struct CachedCollection {
    pub id: String,
    pub title: String,
    pub lower: String,
    pub created_at: i64,
    rowid: i64,
}

#[derive(Default)]
struct Links {
    /// Slots into `tags` in tag order, without duplicates.
    tags: Vec<u32>,
    /// Slots into `collections`, newest first.
    collections: Vec<u32>,
}

/// Tag order everywhere: namespace ASC, created_at DESC, rowid DESC.
fn tag_order(tag: &CachedTag) -> (&str, Reverse<i64>, Reverse<i64>) {
    (
        tag.namespace.as_str(),
        Reverse(tag.created_at),
        Reverse(tag.rowid),
    )
}

/// Each object's tags and collections, decoded once and patched by the
/// container's own writes.
pub struct ReadCache {
    tags: Vec<CachedTag>,
    tag_slots: HashMap<String, u32>,
    collections: Vec<CachedCollection>,
    collection_slots: HashMap<String, u32>,
    objects: HashMap<String, Links>,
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
                conn.prepare("SELECT rowid, id, namespace, text, created_at FROM nvlhd_tags")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                cache.push_tag(row)?;
            }
        }
        {
            let mut stmt =
                conn.prepare("SELECT rowid, id, title, created_at FROM nvlhd_collections")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                cache.push_collection(row)?;
            }
        }
        {
            let mut stmt = conn.prepare("SELECT object_id, tag_id FROM nvlhd_object_tags")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let object: &str = row.get_ref(0)?.as_str().map_err(rusqlite::Error::from)?;
                let tag: &str = row.get_ref(1)?.as_str().map_err(rusqlite::Error::from)?;
                if let Some(&slot) = cache.tag_slots.get(tag) {
                    match cache.objects.get_mut(object) {
                        Some(links) => links.tags.push(slot),
                        None => {
                            cache.objects.insert(
                                object.to_owned(),
                                Links {
                                    tags: vec![slot],
                                    collections: Vec::new(),
                                },
                            );
                        }
                    }
                }
            }
        }
        {
            let mut stmt =
                conn.prepare("SELECT object_id, collection_id FROM nvlhd_collection_objects")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let object: &str = row.get_ref(0)?.as_str().map_err(rusqlite::Error::from)?;
                let collection: &str = row.get_ref(1)?.as_str().map_err(rusqlite::Error::from)?;
                if let Some(&slot) = cache.collection_slots.get(collection) {
                    cache
                        .objects
                        .entry(object.to_owned())
                        .or_default()
                        .collections
                        .push(slot);
                }
            }
        }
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

    /// Row: rowid, id, namespace, text, created_at.
    fn push_tag(&mut self, row: &rusqlite::Row<'_>) -> Result<u32> {
        let id: String = row.get(1)?;
        if let Some(&slot) = self.tag_slots.get(&id) {
            return Ok(slot);
        }
        let text: String = row.get(3)?;
        let slot = self.tags.len() as u32;
        self.tag_slots.insert(id.clone(), slot);
        self.tags.push(CachedTag {
            id,
            namespace: row.get(2)?,
            lower: text.to_lowercase(),
            text,
            created_at: row.get(4)?,
            rowid: row.get(0)?,
        });
        Ok(slot)
    }

    /// Row: rowid, id, title, created_at.
    fn push_collection(&mut self, row: &rusqlite::Row<'_>) -> Result<u32> {
        let id: String = row.get(1)?;
        if let Some(&slot) = self.collection_slots.get(&id) {
            return Ok(slot);
        }
        let title: String = row.get(2)?;
        let slot = self.collections.len() as u32;
        self.collection_slots.insert(id.clone(), slot);
        self.collections.push(CachedCollection {
            id,
            lower: title.to_lowercase(),
            title,
            created_at: row.get(3)?,
            rowid: row.get(0)?,
        });
        Ok(slot)
    }

    pub(crate) fn refresh_object(&mut self, conn: &Connection, object_id: &str) -> Result<()> {
        let mut tags = Vec::new();
        {
            let mut stmt = conn.prepare_cached(
                "SELECT t.rowid, t.id, t.namespace, t.text, t.created_at
                 FROM nvlhd_object_tags ot JOIN nvlhd_tags t ON t.id = ot.tag_id
                 WHERE ot.object_id = ?1",
            )?;
            let mut rows = stmt.query(params![object_id])?;
            while let Some(row) = rows.next()? {
                tags.push(self.push_tag(row)?);
            }
        }
        let mut collections = Vec::new();
        {
            let mut stmt = conn.prepare_cached(
                "SELECT c.rowid, c.id, c.title, c.created_at
                 FROM nvlhd_collection_objects co JOIN nvlhd_collections c ON c.id = co.collection_id
                 WHERE co.object_id = ?1",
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

    pub(crate) fn forget_object(&mut self, object_id: &str) {
        self.objects.remove(object_id);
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
        self.object_tags(object_id)
            .any(|tag| tag.lower.contains(lower_query))
            || self
                .object_collections(object_id)
                .any(|collection| collection.lower.contains(lower_query))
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
        (Reverse(collection.created_at), Reverse(collection.rowid))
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
        let member = "SELECT 1 FROM nvlhd_collection_objects co WHERE co.object_id = o.id";
        match &self.membership {
            Membership::Any => {}
            Membership::InSome => clauses.push(format!("EXISTS ({member})")),
            Membership::InNone => clauses.push(format!("NOT EXISTS ({member})")),
            Membership::AnyOf(ids) | Membership::AllOf(ids) if ids.is_empty() => {
                clauses.push("0".to_owned())
            }
            Membership::AnyOf(ids) => {
                clauses.push(format!(
                    "EXISTS ({member} AND co.collection_id IN ({}))",
                    marks(ids.len())
                ));
                values.extend(ids.iter().cloned().map(Value::Text));
            }
            Membership::AllOf(ids) => {
                clauses.push(format!(
                    "(SELECT COUNT(DISTINCT co.collection_id) FROM nvlhd_collection_objects co
                      WHERE co.object_id = o.id AND co.collection_id IN ({})) = ?",
                    marks(ids.len())
                ));
                values.extend(ids.iter().cloned().map(Value::Text));
                values.push(Value::Integer(ids.len() as i64));
            }
        }
        for id in &self.within {
            clauses.push(format!("EXISTS ({member} AND co.collection_id = ?)"));
            values.push(Value::Text(id.clone()));
        }
        for (namespace, text) in &self.tags {
            clauses.push(
                "EXISTS (SELECT 1 FROM nvlhd_object_tags ot JOIN nvlhd_tags t ON t.id = ot.tag_id
                         WHERE ot.object_id = o.id AND t.namespace = ? AND t.text_norm = ?)"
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
                Ok(rows
                    .into_iter()
                    .filter(|(id, _)| cache.matches_text(id, text))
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
